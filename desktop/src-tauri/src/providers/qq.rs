use super::common;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::Notify;

const CLASSIC_SEARCH_URL: &str = "https://c.y.qq.com/soso/fcgi-bin/client_search_cp";
const VKEYS_SEARCH_URL: &str = "https://api.vkeys.cn/v2/music/tencent/search/song";
const CLASSIC_SEARCH_TIMEOUT: Duration = Duration::from_secs(6);
const VKEYS_SEARCH_TIMEOUT: Duration = Duration::from_secs(7);
const TOTAL_SEARCH_TIMEOUT: Duration = Duration::from_secs(14);
const SEARCH_RERACE_INTERVAL_SECS: f64 = 24.0 * 3600.0;
const DEFAULT_RATE_LIMIT_COOLDOWN_SECS: f64 = 5.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum SearchRoute {
    Classic,
    Vkeys,
}

impl SearchRoute {
    fn other(self) -> Self {
        match self {
            Self::Classic => Self::Vkeys,
            Self::Vkeys => Self::Classic,
        }
    }
}

#[derive(Default)]
struct RouterState {
    preferred_route: Option<SearchRoute>,
    last_race_at: Option<f64>,
    racing: bool,
    generation: u64,
    rate_limited_until: HashMap<SearchRoute, f64>,
}

/// 应用级内存 QQ 搜索路线选择器（不持久化，重启后重新建立）。
#[derive(Clone)]
pub struct QqSearchRouter {
    inner: Arc<Mutex<RouterState>>,
    notify: Arc<Notify>,
    clock: Arc<dyn Fn() -> f64 + Send + Sync>,
    rerace_interval_secs: f64,
    rate_limit_cooldown_secs: f64,
}

impl Default for QqSearchRouter {
    fn default() -> Self {
        Self::new()
    }
}

impl QqSearchRouter {
    pub fn new() -> Self {
        let start = Instant::now();
        Self {
            inner: Arc::new(Mutex::new(RouterState::default())),
            notify: Arc::new(Notify::new()),
            clock: Arc::new(move || start.elapsed().as_secs_f64()),
            rerace_interval_secs: SEARCH_RERACE_INTERVAL_SECS,
            rate_limit_cooldown_secs: DEFAULT_RATE_LIMIT_COOLDOWN_SECS,
        }
    }

    #[cfg(test)]
    fn with_clock(
        clock: Arc<dyn Fn() -> f64 + Send + Sync>,
        rerace_interval_secs: f64,
        rate_limit_cooldown_secs: f64,
    ) -> Self {
        Self {
            inner: Arc::new(Mutex::new(RouterState::default())),
            notify: Arc::new(Notify::new()),
            clock,
            rerace_interval_secs,
            rate_limit_cooldown_secs,
        }
    }

    fn now(&self) -> f64 {
        (self.clock)()
    }

    fn is_rate_limited(&self, route: SearchRoute) -> bool {
        let now = self.now();
        let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(&until) = st.rate_limited_until.get(&route) {
            if now < until {
                return true;
            }
            st.rate_limited_until.remove(&route);
        }
        false
    }

    fn record_rate_limit(&self, route: SearchRoute, err: &RouteError) {
        if err.code != "upstream_rate_limited" {
            return;
        }
        let cooldown = err.retry_after.unwrap_or(self.rate_limit_cooldown_secs);
        if cooldown > 0.0 {
            let until = self.now() + cooldown;
            let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let entry = st.rate_limited_until.entry(route).or_insert(0.0);
            if until > *entry {
                *entry = until;
            }
        }
    }
}

struct RaceGuard {
    inner: Arc<Mutex<RouterState>>,
    notify: Arc<Notify>,
    race_gen: u64,
    committed: bool,
}

impl Drop for RaceGuard {
    fn drop(&mut self) {
        if !self.committed {
            let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if st.racing && st.generation == self.race_gen {
                st.racing = false;
                st.generation += 1;
                drop(st);
                self.notify.notify_waiters();
            }
        }
    }
}

#[derive(Clone, Debug)]
struct RouteError {
    code: String,
    platform_restricted: bool,
    retry_after: Option<f64>,
}

impl RouteError {
    fn new(code: impl Into<String>, platform_restricted: bool, retry_after: Option<f64>) -> Self {
        Self {
            code: code.into(),
            platform_restricted,
            retry_after,
        }
    }

    fn priority(&self) -> u8 {
        match self.code.as_str() {
            "access_denied" if self.platform_restricted => 4,
            "access_denied" => 3,
            "upstream_rate_limited" => 2,
            "upstream_timeout" => 1,
            _ => 0,
        }
    }
}

fn pick_combined_error(a: RouteError, b: RouteError) -> RouteError {
    if a.priority() >= b.priority() {
        a
    } else {
        b
    }
}

fn parse_retry_after(header: Option<&reqwest::header::HeaderValue>) -> Option<f64> {
    let raw = header?.to_str().ok()?.trim();
    if raw.is_empty() {
        return None;
    }
    if let Ok(secs) = raw.parse::<u64>() {
        return Some((secs as f64).min(3600.0));
    }
    None
}

fn album_cover_url(mid: &str) -> Option<String> {
    (!mid.is_empty() && mid.len() <= 64 && mid.bytes().all(|c| c.is_ascii_alphanumeric()))
        .then(|| format!("https://y.gtimg.cn/music/photo_new/T002R500x500M000{mid}.jpg"))
}

fn parse_vkeys_cover(raw: Option<&str>) -> Option<String> {
    let url = reqwest::Url::parse(raw?).ok()?;
    if !matches!(url.scheme(), "http" | "https")
        || !matches!(url.host_str(), Some("y.qq.com" | "y.gtimg.cn"))
    {
        return None;
    }
    let rest = url.path().strip_prefix("/music/photo_new/T002R")?;
    let (_, mid_jpg) = rest.split_once("M000")?;
    let mid = mid_jpg.strip_suffix(".jpg")?;
    album_cover_url(mid)
}

fn parse_vkeys_duration(value: &Value) -> Option<f64> {
    if let Some(secs) = value.as_f64() {
        return (secs.is_finite() && secs >= 0.0).then_some(secs);
    }
    let text = value.as_str()?.trim();
    if text.is_empty() {
        return None;
    }
    let mut rest = text;
    let mut total: u64 = 0;
    let mut matched = false;
    for (unit, factor) in [("小时", 3600u64), ("分", 60u64), ("秒", 1u64)] {
        if let Some((num, tail)) = rest.split_once(unit) {
            let n = num.parse::<u64>().ok()?;
            total = total.checked_add(n.checked_mul(factor)?)?;
            rest = tail;
            matched = true;
        }
    }
    (matched && rest.is_empty()).then_some(total as f64)
}

pub fn candidate(row: &Value) -> Option<Value> {
    let cover = row["album"]["mid"]
        .as_str()
        .or(row["albummid"].as_str())
        .and_then(album_cover_url);
    let id = row["mid"].as_str().or(row["songmid"].as_str())?;
    let title = row
        .get("title")
        .or(row.get("songname"))
        .or(row.get("name"))?;
    common::candidate(
        "qq",
        id.into(),
        title,
        &row["singer"],
        row["album"]
            .get("title")
            .or(row["album"].get("name"))
            .or(row.get("albumname"))
            .cloned()
            .unwrap_or(Value::Null),
        row["interval"].as_f64(),
        json!(cover),
    )
}

pub fn vkeys_candidate(row: &Value) -> Option<Value> {
    let id = row["mid"].as_str()?;
    let title = row.get("song")?;
    let artists_value = if row["singer_list"]
        .as_array()
        .is_some_and(|list| !list.is_empty())
    {
        row["singer_list"].clone()
    } else if let Some(singer) = row["singer"].as_str() {
        Value::Array(
            singer
                .split('/')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|name| json!({"name": name}))
                .collect(),
        )
    } else {
        json!([])
    };
    let album = row["album"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| json!(s))
        .unwrap_or(Value::Null);
    let cover = parse_vkeys_cover(row["cover"].as_str());
    common::candidate(
        "qq",
        id.into(),
        title,
        &artists_value,
        album,
        parse_vkeys_duration(&row["interval"]),
        json!(cover),
    )
}

fn parse_search_page(body: &Value) -> Result<(String, u64, Option<&'static str>, u64), String> {
    let query = body["query"].as_str().unwrap_or("").trim();
    let limit = body["limit"].as_u64().unwrap_or(15);
    if query.is_empty() || query.chars().count() > 80 || !(1..=15).contains(&limit) {
        return Err("invalid_input".into());
    }
    if body["cursor"].is_null() {
        return Ok((query.to_owned(), limit, None, 1));
    }
    let cursor = body["cursor"].as_str().ok_or("invalid_input")?;
    let (route, rest) = if let Some(tail) = cursor.strip_prefix("vkeys:") {
        ("vkeys", tail)
    } else {
        ("classic", cursor)
    };
    let (p, l) = rest.split_once(':').ok_or("invalid_input")?;
    let p = p.parse::<u64>().map_err(|_| "invalid_input")?;
    if !(2..=10).contains(&p) || l != limit.to_string() {
        return Err("invalid_input".into());
    }
    Ok((query.to_owned(), limit, Some(route), p))
}

// 仅在技术性失败时切换备用搜索；权限拒绝、限流与合法空结果不得回退。
fn may_try_another_search_route(error: &str) -> bool {
    matches!(
        error,
        "upstream_failure"
            | "upstream_timeout"
            | "upstream_invalid_response"
            | "provider_context_rejected"
    )
}

async fn fetch_search_json(
    request: reqwest::RequestBuilder,
    timeout: Duration,
    platform_access: bool,
) -> Result<(Value, Option<f64>), RouteError> {
    let mut response = tokio::time::timeout(timeout, request.send())
        .await
        .map_err(|_| RouteError::new("upstream_timeout", false, None))?
        .map_err(|e| {
            RouteError::new(
                if e.is_timeout() {
                    "upstream_timeout"
                } else {
                    "upstream_failure"
                },
                false,
                None,
            )
        })?;
    let retry_after = parse_retry_after(response.headers().get("retry-after"));
    match response.status().as_u16() {
        200 => {}
        401 | 403 => return Err(RouteError::new("access_denied", platform_access, None)),
        429 => {
            return Err(RouteError::new(
                "upstream_rate_limited",
                false,
                retry_after,
            ))
        }
        _ => return Err(RouteError::new("upstream_failure", false, None)),
    }
    let bytes = tokio::time::timeout(timeout, async {
        let mut out = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| RouteError::new("upstream_failure", false, None))?
        {
            if out.len() + chunk.len() > 2 * 1024 * 1024 {
                return Err(RouteError::new("upstream_invalid_response", false, None));
            }
            out.extend_from_slice(&chunk);
        }
        Ok(out)
    })
    .await
    .map_err(|_| RouteError::new("upstream_timeout", false, None))??;
    let data: Value = serde_json::from_slice(&bytes)
        .map_err(|_| RouteError::new("upstream_invalid_response", false, None))?;
    Ok((data, retry_after))
}

async fn search_classic(
    client: &reqwest::Client,
    endpoint: &str,
    query: &str,
    limit: u64,
    page: u64,
    timeout: Duration,
) -> Result<Value, RouteError> {
    let (data, retry_after) = fetch_search_json(
        client
            .get(endpoint)
            .header("Referer", "https://y.qq.com/")
            .query(&[
                ("w", query.to_owned()),
                ("p", page.to_string()),
                ("n", limit.to_string()),
                ("format", "json".into()),
                ("t", "0".into()),
                ("platform", "yqq.json".into()),
                ("new_json", "1".into()),
            ]),
        timeout,
        true,
    )
    .await?;
    match (data["code"].as_i64(), data["code"].as_str()) {
        (Some(401 | 403), _) | (_, Some("401" | "403")) => {
            return Err(RouteError::new("access_denied", true, None))
        }
        (Some(429), _) | (_, Some("429")) => {
            return Err(RouteError::new(
                "upstream_rate_limited",
                false,
                retry_after,
            ))
        }
        (Some(n), _) if n != 0 => {
            return Err(RouteError::new("provider_context_rejected", false, None))
        }
        (_, Some(s)) if s != "0" => {
            return Err(RouteError::new("provider_context_rejected", false, None))
        }
        _ => {}
    }
    common::result(
        &data["data"]["song"]["list"],
        &data["data"]["song"]["totalnum"],
        limit,
        page,
        candidate,
    )
    .map_err(|code| RouteError::new(code, false, None))
}

async fn search_vkeys(
    client: &reqwest::Client,
    endpoint: &str,
    query: &str,
    limit: u64,
    page: u64,
    timeout: Duration,
) -> Result<Value, RouteError> {
    let (data, retry_after) = fetch_search_json(
        client.get(endpoint).query(&[
            ("word", query.to_owned()),
            ("page", page.to_string()),
            ("num", limit.to_string()),
        ]),
        timeout,
        false,
    )
    .await?;
    match (data["code"].as_i64(), data["code"].as_str()) {
        (Some(200), _) | (_, Some("200")) => {}
        (Some(401 | 403), _) | (_, Some("401" | "403")) => {
            return Err(RouteError::new("access_denied", false, None))
        }
        (Some(429), _) | (_, Some("429")) => {
            return Err(RouteError::new(
                "upstream_rate_limited",
                false,
                retry_after,
            ))
        }
        (None, None) => return Err(RouteError::new("upstream_invalid_response", false, None)),
        _ => return Err(RouteError::new("upstream_failure", false, None)),
    }
    common::check_access(&data).map_err(|code| RouteError::new(code, true, None))?;
    let rows = data["data"]
        .as_array()
        .ok_or_else(|| RouteError::new("upstream_invalid_response", false, None))?;
    if rows.iter().any(|row| !row.is_object()) {
        return Err(RouteError::new("upstream_invalid_response", false, None));
    }
    let mut items = Vec::new();
    for row in rows.iter().take(limit as usize).filter_map(vkeys_candidate) {
        if !items
            .iter()
            .any(|old: &Value| old["identity"] == row["identity"])
        {
            items.push(row);
        }
    }
    let more = (rows.len() as u64) >= limit && page < 10;
    Ok(json!({
        "items": items,
        "nextCursor": more.then(|| format!("vkeys:{}:{limit}", page + 1)),
    }))
}

#[allow(clippy::too_many_arguments)]
async fn run_route(
    client: &reqwest::Client,
    router: &QqSearchRouter,
    route: SearchRoute,
    classic_url: &str,
    vkeys_url: &str,
    query: &str,
    limit: u64,
    page: u64,
    classic_timeout: Duration,
    vkeys_timeout: Duration,
    deadline: Instant,
) -> Result<Value, RouteError> {
    if router.is_rate_limited(route) {
        return Err(RouteError::new("upstream_rate_limited", false, None));
    }
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(RouteError::new("upstream_timeout", false, None));
    }
    let outcome = match route {
        SearchRoute::Classic => {
            search_classic(
                client,
                classic_url,
                query,
                limit,
                page,
                classic_timeout.min(remaining),
            )
            .await
        }
        SearchRoute::Vkeys => {
            search_vkeys(
                client,
                vkeys_url,
                query,
                limit,
                page,
                vkeys_timeout.min(remaining),
            )
            .await
        }
    };
    if let Err(ref err) = outcome {
        router.record_rate_limit(route, err);
    }
    outcome
}

#[allow(clippy::too_many_arguments)]
async fn race_search(
    client: &reqwest::Client,
    router: &QqSearchRouter,
    race_gen: u64,
    classic_url: &str,
    vkeys_url: &str,
    query: &str,
    limit: u64,
    page: u64,
    classic_timeout: Duration,
    vkeys_timeout: Duration,
    deadline: Instant,
) -> Result<Value, String> {
    let mut guard = RaceGuard {
        inner: router.inner.clone(),
        notify: router.notify.clone(),
        race_gen,
        committed: false,
    };

    let commit_winner = |guard: &mut RaceGuard, winner: SearchRoute| {
        let now = router.now();
        let mut st = router.inner.lock().unwrap_or_else(|e| e.into_inner());
        if st.generation == race_gen {
            st.preferred_route = Some(winner);
            st.last_race_at = Some(now);
            st.racing = false;
            st.generation += 1;
            guard.committed = true;
            drop(st);
            router.notify.notify_waiters();
        }
    };

    let commit_both_failed = |guard: &mut RaceGuard, err_a: &RouteError, err_b: &RouteError| {
        let mut st = router.inner.lock().unwrap_or_else(|e| e.into_inner());
        if st.generation == race_gen {
            if may_try_another_search_route(&err_a.code)
                && may_try_another_search_route(&err_b.code)
            {
                st.preferred_route = None;
            }
            st.racing = false;
            st.generation += 1;
            guard.committed = true;
            drop(st);
            router.notify.notify_waiters();
        }
    };

    let classic_fut = run_route(
        client,
        router,
        SearchRoute::Classic,
        classic_url,
        vkeys_url,
        query,
        limit,
        page,
        classic_timeout,
        vkeys_timeout,
        deadline,
    );
    let vkeys_fut = run_route(
        client,
        router,
        SearchRoute::Vkeys,
        classic_url,
        vkeys_url,
        query,
        limit,
        page,
        classic_timeout,
        vkeys_timeout,
        deadline,
    );
    tokio::pin!(classic_fut, vkeys_fut);

    let (first_route, first_res) = tokio::select! {
        res = &mut classic_fut => (SearchRoute::Classic, res),
        res = &mut vkeys_fut => (SearchRoute::Vkeys, res),
    };

    match first_res {
        Ok(page_val) => {
            commit_winner(&mut guard, first_route);
            return Ok(page_val);
        }
        Err(first_err) => {
            // 明确适用于 QQ 平台/账号/资源本身的限制立即遵守，直接取消另一条路线。
            if first_err.code == "access_denied" && first_err.platform_restricted {
                return Err(first_err.code);
            }
            let second_route = first_route.other();
            let second_res = match second_route {
                SearchRoute::Classic => classic_fut.await,
                SearchRoute::Vkeys => vkeys_fut.await,
            };
            match second_res {
                Ok(page_val) => {
                    commit_winner(&mut guard, second_route);
                    Ok(page_val)
                }
                Err(second_err) => {
                    commit_both_failed(&mut guard, &first_err, &second_err);
                    Err(pick_combined_error(first_err, second_err).code)
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn steady_search(
    client: &reqwest::Client,
    router: &QqSearchRouter,
    route: SearchRoute,
    start_gen: u64,
    classic_url: &str,
    vkeys_url: &str,
    query: &str,
    limit: u64,
    page: u64,
    classic_timeout: Duration,
    vkeys_timeout: Duration,
    deadline: Instant,
) -> Result<Value, String> {
    match run_route(
        client,
        router,
        route,
        classic_url,
        vkeys_url,
        query,
        limit,
        page,
        classic_timeout,
        vkeys_timeout,
        deadline,
    )
    .await
    {
        Ok(page_val) => Ok(page_val),
        Err(first_err) => {
            // 稳态单路线遇到明确权限拒绝或限流时直接返回，不主动请求备用路线规避限制。
            if !may_try_another_search_route(&first_err.code) {
                return Err(first_err.code);
            }
            let fallback = route.other();
            match run_route(
                client,
                router,
                fallback,
                classic_url,
                vkeys_url,
                query,
                limit,
                page,
                classic_timeout,
                vkeys_timeout,
                deadline,
            )
            .await
            {
                Ok(page_val) => {
                    let mut st = router.inner.lock().unwrap_or_else(|e| e.into_inner());
                    if st.generation == start_gen {
                        st.preferred_route = Some(fallback);
                        st.generation += 1;
                    }
                    Ok(page_val)
                }
                Err(second_err) => {
                    if may_try_another_search_route(&second_err.code) {
                        let mut st = router.inner.lock().unwrap_or_else(|e| e.into_inner());
                        if st.generation == start_gen && !st.racing {
                            st.preferred_route = None;
                            st.generation += 1;
                        }
                    }
                    Err(pick_combined_error(first_err, second_err).code)
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn search_with_router_and_endpoints(
    client: &reqwest::Client,
    router: &QqSearchRouter,
    body: &Value,
    classic_url: &str,
    vkeys_url: &str,
    classic_timeout: Duration,
    vkeys_timeout: Duration,
    total_timeout: Duration,
) -> Result<Value, String> {
    let (query, limit, pinned, page) = parse_search_page(body)?;
    let deadline = Instant::now() + total_timeout;

    if let Some(pinned_name) = pinned {
        let route = if pinned_name == "classic" {
            SearchRoute::Classic
        } else {
            SearchRoute::Vkeys
        };
        return run_route(
            client,
            router,
            route,
            classic_url,
            vkeys_url,
            &query,
            limit,
            page,
            classic_timeout,
            vkeys_timeout,
            deadline,
        )
        .await
        .map_err(|e| e.code);
    }

    enum Action {
        Steady(SearchRoute, u64),
        Race(u64),
        Wait,
    }

    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err("upstream_timeout".into());
        }
        let notified = router.notify.notified();
        tokio::pin!(notified);

        let action = {
            let now = router.now();
            let mut st = router.inner.lock().unwrap_or_else(|e| e.into_inner());
            let pref = st.preferred_route;
            let needs_rerace = pref.is_none()
                || st
                    .last_race_at
                    .is_none_or(|t| (now - t) >= router.rerace_interval_secs);

            if !needs_rerace {
                Action::Steady(pref.unwrap(), st.generation)
            } else if !st.racing {
                st.racing = true;
                st.generation += 1;
                Action::Race(st.generation)
            } else if let Some(existing) = pref {
                // 周期性重新竞速期间，已有优先路线时其他请求可继续使用该路线。
                Action::Steady(existing, st.generation)
            } else {
                // 在释放锁之前注册通知，彻底避免冷启动等待丢失唤醒。
                notified.as_mut().enable();
                Action::Wait
            }
        };

        match action {
            Action::Steady(route, start_gen) => {
                return steady_search(
                    client,
                    router,
                    route,
                    start_gen,
                    classic_url,
                    vkeys_url,
                    &query,
                    limit,
                    page,
                    classic_timeout,
                    vkeys_timeout,
                    deadline,
                )
                .await;
            }
            Action::Race(race_gen) => {
                return race_search(
                    client,
                    router,
                    race_gen,
                    classic_url,
                    vkeys_url,
                    &query,
                    limit,
                    page,
                    classic_timeout,
                    vkeys_timeout,
                    deadline,
                )
                .await;
            }
            Action::Wait => {
                tokio::time::timeout(remaining, notified)
                    .await
                    .map_err(|_| "upstream_timeout")?;
            }
        }
    }
}

pub async fn search_with_router(
    client: &reqwest::Client,
    router: &QqSearchRouter,
    body: &Value,
) -> Result<Value, String> {
    search_with_router_and_endpoints(
        client,
        router,
        body,
        CLASSIC_SEARCH_URL,
        VKEYS_SEARCH_URL,
        CLASSIC_SEARCH_TIMEOUT,
        VKEYS_SEARCH_TIMEOUT,
        TOTAL_SEARCH_TIMEOUT,
    )
    .await
}

#[allow(dead_code)]
pub async fn search(client: &reqwest::Client, body: &Value) -> Result<Value, String> {
    let router = QqSearchRouter::new();
    search_with_router(client, &router, body).await
}
pub fn media(data: Value, id: &str) -> Result<String, String> {
    let result = &data["req_0"];
    if data["code"].as_i64().is_some_and(|n| n != 0) || result["code"] != 0 {
        return Err("provider_context_rejected".into());
    }
    let rows = result["data"]["midurlinfo"]
        .as_array()
        .ok_or("upstream_invalid_response")?;
    if rows.len() != 1 || rows[0]["songmid"] != id {
        return Err("source_verification_failed".into());
    }
    let row = &rows[0];
    if matches!(row["result"].as_i64(), Some(301 | 401 | 403)) {
        return Err("access_denied".into());
    }
    common::check_access(row)?;
    let purl = row["purl"]
        .as_str()
        .filter(|s| !s.is_empty())
        .or(row["wifiurl"].as_str().filter(|s| !s.is_empty()))
        .ok_or("anonymous_media_unavailable")?;
    let base = result["data"]["sip"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .find(|s| s.starts_with("http"));
    if purl.starts_with("http://") || purl.starts_with("https://") {
        return Ok(purl.into());
    }
    reqwest::Url::parse(base.ok_or("upstream_invalid_response")?)
        .and_then(|u| u.join(purl))
        .map(|u| u.to_string())
        .map_err(|_| "untrusted_media".into())
}
pub async fn resolve(client: &reqwest::Client, id: &str) -> Result<String, String> {
    let guid = uuid::Uuid::new_v4().as_u128() % 9_000_000_000 + 1_000_000_000;
    let payload = json!({"comm":{"ct":24,"cv":0,"format":"json","uin":"0"},"req_0":{"module":"music.vkey.GetVkey","method":"UrlGetVkey","param":{"songmid":[id],"songtype":[0],"guid":guid.to_string(),"uin":"0","loginflag":0,"platform":"20"}}});
    media(
        common::json(
            client
                .get("https://u.y.qq.com/cgi-bin/musicu.fcg")
                .header("Referer", "https://y.qq.com/")
                .query(&[("data", payload.to_string())]),
        )
        .await?,
        id,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anonymous_media_requires_matching_identity_and_respects_denial() {
        let id = "0039MnYb0qxYhV";
        let data = |purl, result| {
            json!({
                "code": 0,
                "req_0": {"code": 0, "data": {
                    "sip": ["https://stream.qqmusic.qq.com/"],
                    "midurlinfo": [{"songmid": id, "result": result, "purl": purl, "wifiurl": ""}],
                }},
            })
        };

        assert!(media(data("fixture.mp3", 0), id).is_ok());
        assert_eq!(
            media(data("", 104003), id).unwrap_err(),
            "anonymous_media_unavailable"
        );
        assert_eq!(
            media(data("fixture.mp3", 403), id).unwrap_err(),
            "access_denied"
        );
        assert_eq!(
            media(data("fixture.mp3", 0), "wrongMID").unwrap_err(),
            "source_verification_failed"
        );
    }

    #[test]
    fn vkeys_candidate_normalizes_cover_duration_and_cursors() {
        let row = json!({
            "mid": "0039MnYb0qxYhV",
            "song": "晴天 (Live)",
            "album": "叶惠美",
            "singer": "周杰伦",
            "singer_list": [{"name": "周杰伦"}],
            "cover": "https://y.qq.com/music/photo_new/T002R800x800M000000MkMni19ClKG.jpg",
            "interval": "4分29秒",
        });
        let song = vkeys_candidate(&row).unwrap();
        assert_eq!(song["identity"]["providerId"], "qq");
        assert_eq!(song["identity"]["platformId"], "0039MnYb0qxYhV");
        assert_eq!(song["title"], "晴天 (Live)");
        assert_eq!(song["artists"], json!(["周杰伦"]));
        assert_eq!(song["durationSeconds"], 269.0);
        let cover = song["cover"].as_str().unwrap();
        assert_eq!(
            cover,
            "https://y.gtimg.cn/music/photo_new/T002R500x500M000000MkMni19ClKG.jpg"
        );
        assert!(crate::covers::valid_url("qq", cover));

        let fallback_singer = vkeys_candidate(&json!({
            "mid": "004Fs2FP1EvZYc",
            "song": "晴天 (Live)",
            "singer": "周杰伦/嘉宾",
            "cover": "https://evil.example/music/photo_new/T002R800x800M000000MkMni19ClKG.jpg",
            "interval": "1小时2分3秒",
        }))
        .unwrap();
        assert_eq!(fallback_singer["artists"], json!(["周杰伦", "嘉宾"]));
        assert_eq!(fallback_singer["durationSeconds"], 3723.0);
        assert!(fallback_singer["cover"].is_null());

        assert_eq!(
            parse_search_page(&json!({"query":"晴天","limit":15,"cursor":null})).unwrap(),
            ("晴天".into(), 15, None, 1)
        );
        assert_eq!(
            parse_search_page(&json!({"query":"晴天","limit":15,"cursor":"2:15"})).unwrap(),
            ("晴天".into(), 15, Some("classic"), 2)
        );
        assert_eq!(
            parse_search_page(&json!({"query":"晴天","limit":15,"cursor":"vkeys:2:15"})).unwrap(),
            ("晴天".into(), 15, Some("vkeys"), 2)
        );
        for bad in ["vkeys:1:15", "vkeys:2:10", "vkeys:11:15", "mobile:2:15"] {
            assert!(
                parse_search_page(&json!({"query":"晴天","limit":15,"cursor":bad})).is_err(),
                "{bad}"
            );
        }
    }

    #[tokio::test]
    async fn search_race_stickiness_switch_rerace_limits_and_cursor_pinning() {
        use axum::{
            http::{header, HeaderMap, StatusCode},
            routing::get,
            Router,
        };
        use std::sync::{
            atomic::{AtomicU64, AtomicUsize, Ordering},
            Arc, Mutex,
        };

        #[derive(Clone)]
        struct Modes {
            classic: Arc<Mutex<String>>,
            vkeys: Arc<Mutex<String>>,
        }

        async fn start_mock(
            classic_init: &str,
            vkeys_init: &str,
        ) -> (
            String,
            String,
            Arc<AtomicUsize>,
            Arc<AtomicUsize>,
            Modes,
        ) {
            let classic_hits = Arc::new(AtomicUsize::new(0));
            let vkeys_hits = Arc::new(AtomicUsize::new(0));
            let modes = Modes {
                classic: Arc::new(Mutex::new(classic_init.to_string())),
                vkeys: Arc::new(Mutex::new(vkeys_init.to_string())),
            };
            let ch = classic_hits.clone();
            let vh = vkeys_hits.clone();
            let mc = modes.classic.clone();
            let mv = modes.vkeys.clone();
            let app = Router::new()
                .route(
                    "/classic",
                    get(move || {
                        let ch = ch.clone();
                        let mc = mc.clone();
                        async move {
                            ch.fetch_add(1, Ordering::SeqCst);
                            let mode = mc.lock().unwrap().clone();
                            let mut headers = HeaderMap::new();
                            match mode.as_str() {
                                "ok" => (
                                    StatusCode::OK,
                                    headers,
                                    json!({"code":0,"data":{"song":{"list":[
                                        {"mid":"0039MnYb0qxYhV","title":"晴天","singer":[{"name":"周杰伦"}],"interval":269}
                                    ],"totalnum":5}}})
                                    .to_string(),
                                ),
                                "ok_slow" => {
                                    tokio::time::sleep(Duration::from_millis(120)).await;
                                    (
                                        StatusCode::OK,
                                        headers,
                                        json!({"code":0,"data":{"song":{"list":[
                                            {"mid":"0039MnYb0qxYhV","title":"晴天","singer":[{"name":"周杰伦"}],"interval":269}
                                        ],"totalnum":5}}})
                                        .to_string(),
                                    )
                                }
                                "empty" => (
                                    StatusCode::OK,
                                    headers,
                                    json!({"code":0,"data":{"song":{"list":[],"totalnum":0}}})
                                        .to_string(),
                                ),
                                "403" => (StatusCode::FORBIDDEN, headers, String::new()),
                                "429_30" => {
                                    headers.insert(header::RETRY_AFTER, "30".parse().unwrap());
                                    (StatusCode::TOO_MANY_REQUESTS, headers, String::new())
                                }
                                "429" => (StatusCode::TOO_MANY_REQUESTS, headers, String::new()),
                                "slow" => {
                                    tokio::time::sleep(Duration::from_millis(300)).await;
                                    (StatusCode::OK, headers, "{}".into())
                                }
                                _ => (StatusCode::BAD_GATEWAY, headers, String::new()),
                            }
                        }
                    }),
                )
                .route(
                    "/vkeys",
                    get(move || {
                        let vh = vh.clone();
                        let mv = mv.clone();
                        async move {
                            vh.fetch_add(1, Ordering::SeqCst);
                            let mode = mv.lock().unwrap().clone();
                            let headers = HeaderMap::new();
                            match mode.as_str() {
                                "ok_full" => (
                                    StatusCode::OK,
                                    headers,
                                    json!({"code":200,"data":[
                                        {"mid":"0039MnYb0qxYhV","song":"晴天","singer_list":[{"name":"周杰伦"}],"interval":"4分29秒"},
                                        {"mid":"004Fs2FP1EvZYc","song":"晴天 (Live)","singer_list":[{"name":"周杰伦"}],"interval":"4分9秒"}
                                    ]})
                                    .to_string(),
                                ),
                                "ok_slow" => {
                                    tokio::time::sleep(Duration::from_millis(120)).await;
                                    (
                                        StatusCode::OK,
                                        headers,
                                        json!({"code":200,"data":[
                                            {"mid":"0039MnYb0qxYhV","song":"晴天","singer_list":[{"name":"周杰伦"}],"interval":"4分29秒"},
                                            {"mid":"004Fs2FP1EvZYc","song":"晴天 (Live)","singer_list":[{"name":"周杰伦"}],"interval":"4分9秒"}
                                        ]})
                                        .to_string(),
                                    )
                                }
                                "ok_last" => (
                                    StatusCode::OK,
                                    headers,
                                    json!({"code":200,"data":[
                                        {"mid":"004Fs2FP1EvZYc","song":"晴天 (Live)","singer_list":[{"name":"周杰伦"}],"interval":"4分9秒"}
                                    ]})
                                    .to_string(),
                                ),
                                "platform_blocked" => (
                                    StatusCode::OK,
                                    headers,
                                    json!({"code":200,"regionBlocked":true,"data":[]}).to_string(),
                                ),
                                "429" => (StatusCode::TOO_MANY_REQUESTS, headers, String::new()),
                                _ => (StatusCode::BAD_GATEWAY, headers, String::new()),
                            }
                        }
                    }),
                );
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            tokio::spawn(async move {
                axum::serve(listener, app).await.unwrap();
            });
            (
                format!("http://{addr}/classic"),
                format!("http://{addr}/vkeys"),
                classic_hits,
                vkeys_hits,
                modes,
            )
        }

        let client = reqwest::Client::new();
        let req = |cursor: Value| json!({"query":"晴天","limit":2,"cursor":cursor});

        // 1. 首次竞速 Classic 更快并保持为优先路线；稳态仅请求 Classic；故障切换至 vkeys；双失败清除优先路线；24h 重新竞速
        let clock_val = Arc::new(AtomicU64::new(1000));
        let clk = clock_val.clone();
        let router = QqSearchRouter::with_clock(
            Arc::new(move || clk.load(Ordering::SeqCst) as f64),
            SEARCH_RERACE_INTERVAL_SECS,
            DEFAULT_RATE_LIMIT_COOLDOWN_SECS,
        );
        let (cu, vu, ch, vh, modes) = start_mock("ok", "ok_slow").await;
        let p1 = search_with_router_and_endpoints(
            &client,
            &router,
            &req(Value::Null),
            &cu,
            &vu,
            Duration::from_secs(2),
            Duration::from_secs(2),
            Duration::from_secs(5),
        )
        .await
        .unwrap();
        assert_eq!(p1["nextCursor"], "2:2");
        assert_eq!(router.inner.lock().unwrap().preferred_route, Some(SearchRoute::Classic));

        // 稳态仅调用 Classic
        ch.store(0, Ordering::SeqCst);
        vh.store(0, Ordering::SeqCst);
        search_with_router_and_endpoints(
            &client,
            &router,
            &req(Value::Null),
            &cu,
            &vu,
            Duration::from_secs(2),
            Duration::from_secs(2),
            Duration::from_secs(5),
        )
        .await
        .unwrap();
        assert_eq!(ch.load(Ordering::SeqCst), 1);
        assert_eq!(vh.load(Ordering::SeqCst), 0);

        // 稳态 403 / 429 直接返回，不请求备用路线
        for (m, expected) in [("403", "access_denied"), ("429", "upstream_rate_limited")] {
            *modes.classic.lock().unwrap() = m.into();
            ch.store(0, Ordering::SeqCst);
            vh.store(0, Ordering::SeqCst);
            let err = search_with_router_and_endpoints(
                &client,
                &router,
                &req(Value::Null),
                &cu,
                &vu,
                Duration::from_secs(2),
                Duration::from_secs(2),
                Duration::from_secs(5),
            )
            .await
            .unwrap_err();
            assert_eq!(err, expected);
            assert_eq!(ch.load(Ordering::SeqCst), 1);
            assert_eq!(vh.load(Ordering::SeqCst), 0);
        }
        clock_val.fetch_add(10, Ordering::SeqCst); // 清除 5s 默认限流冷却

        // 稳态技术故障（502）切换至 vkeys 并更新 preferred_route
        *modes.classic.lock().unwrap() = "502".into();
        *modes.vkeys.lock().unwrap() = "ok_full".into();
        let switched = search_with_router_and_endpoints(
            &client,
            &router,
            &req(Value::Null),
            &cu,
            &vu,
            Duration::from_secs(2),
            Duration::from_secs(2),
            Duration::from_secs(5),
        )
        .await
        .unwrap();
        assert_eq!(switched["nextCursor"], "vkeys:2:2");
        assert_eq!(router.inner.lock().unwrap().preferred_route, Some(SearchRoute::Vkeys));

        // 不足 24h 仍保持 vkeys 单路线
        clock_val.fetch_add(24 * 3600 - 60, Ordering::SeqCst);
        ch.store(0, Ordering::SeqCst);
        vh.store(0, Ordering::SeqCst);
        search_with_router_and_endpoints(
            &client,
            &router,
            &req(Value::Null),
            &cu,
            &vu,
            Duration::from_secs(2),
            Duration::from_secs(2),
            Duration::from_secs(5),
        )
        .await
        .unwrap();
        assert_eq!(ch.load(Ordering::SeqCst), 0);
        assert_eq!(vh.load(Ordering::SeqCst), 1);

        // 超过 24h 后重新竞速，Classic 更快则切回 Classic
        clock_val.fetch_add(120, Ordering::SeqCst);
        *modes.classic.lock().unwrap() = "ok".into();
        *modes.vkeys.lock().unwrap() = "ok_slow".into();
        let reraced = search_with_router_and_endpoints(
            &client,
            &router,
            &req(Value::Null),
            &cu,
            &vu,
            Duration::from_secs(2),
            Duration::from_secs(2),
            Duration::from_secs(5),
        )
        .await
        .unwrap();
        assert_eq!(reraced["nextCursor"], "2:2");
        assert_eq!(router.inner.lock().unwrap().preferred_route, Some(SearchRoute::Classic));

        // 2. 竞速中平台级限制不可被另一条路线绕过
        for (cm, vm) in [("403", "ok_slow"), ("ok_slow", "platform_blocked")] {
            let r = QqSearchRouter::new();
            let (cu, vu, _, _, _) = start_mock(cm, vm).await;
            let err = search_with_router_and_endpoints(
                &client,
                &r,
                &req(Value::Null),
                &cu,
                &vu,
                Duration::from_secs(2),
                Duration::from_secs(2),
                Duration::from_secs(5),
            )
            .await
            .unwrap_err();
            assert_eq!(err, "access_denied");
        }

        // 3. 竞速中单路线 429 (Retry-After: 30) 与另一条合法成功并存，且后续遵守 Retry-After
        let clk2 = Arc::new(AtomicU64::new(100));
        let clk2_ref = clk2.clone();
        let r_rl = QqSearchRouter::with_clock(
            Arc::new(move || clk2_ref.load(Ordering::SeqCst) as f64),
            SEARCH_RERACE_INTERVAL_SECS,
            DEFAULT_RATE_LIMIT_COOLDOWN_SECS,
        );
        let (cu, vu, ch, _, _) = start_mock("429_30", "ok_slow").await;
        let ok_page = search_with_router_and_endpoints(
            &client,
            &r_rl,
            &req(Value::Null),
            &cu,
            &vu,
            Duration::from_secs(2),
            Duration::from_secs(2),
            Duration::from_secs(5),
        )
        .await
        .unwrap();
        assert_eq!(ok_page["nextCursor"], "vkeys:2:2");
        ch.store(0, Ordering::SeqCst);
        let pinned_err = search_with_router_and_endpoints(
            &client,
            &r_rl,
            &req(json!("2:2")),
            &cu,
            &vu,
            Duration::from_secs(2),
            Duration::from_secs(2),
            Duration::from_secs(5),
        )
        .await
        .unwrap_err();
        assert_eq!(pinned_err, "upstream_rate_limited");
        assert_eq!(ch.load(Ordering::SeqCst), 0);

        // 4. 双路线竞速均失败时保留限流/权限错误，且清除状态供下次重竞
        let r_both = QqSearchRouter::new();
        let (cu, vu, _, _, _) = start_mock("502", "429").await;
        let err = search_with_router_and_endpoints(
            &client,
            &r_both,
            &req(Value::Null),
            &cu,
            &vu,
            Duration::from_secs(2),
            Duration::from_secs(2),
            Duration::from_secs(5),
        )
        .await
        .unwrap_err();
        assert_eq!(err, "upstream_rate_limited");
        assert!(r_both.inner.lock().unwrap().preferred_route.is_none());

        // 5. 分页游标固定来源：Classic 第 2 页失败不切 vkeys，vkeys 第 2 页失败不切 Classic
        let r_pin = QqSearchRouter::new();
        let (cu, vu, ch, vh, _) = start_mock("502", "ok_full").await;
        assert!(search_with_router_and_endpoints(
            &client,
            &r_pin,
            &req(json!("2:2")),
            &cu,
            &vu,
            Duration::from_secs(2),
            Duration::from_secs(2),
            Duration::from_secs(5),
        )
        .await
        .is_err());
        assert_eq!(ch.load(Ordering::SeqCst), 1);
        assert_eq!(vh.load(Ordering::SeqCst), 0);

        let (cu, vu, ch, vh, _) = start_mock("ok", "ok_last").await;
        let p2 = search_with_router_and_endpoints(
            &client,
            &r_pin,
            &req(json!("vkeys:2:2")),
            &cu,
            &vu,
            Duration::from_secs(2),
            Duration::from_secs(2),
            Duration::from_secs(5),
        )
        .await
        .unwrap();
        assert_eq!(ch.load(Ordering::SeqCst), 0);
        assert_eq!(vh.load(Ordering::SeqCst), 1);
        assert!(p2["nextCursor"].is_null());

        let (cu, vu, ch, vh, _) = start_mock("ok", "502").await;
        assert!(search_with_router_and_endpoints(
            &client,
            &r_pin,
            &req(json!("vkeys:2:2")),
            &cu,
            &vu,
            Duration::from_secs(2),
            Duration::from_secs(2),
            Duration::from_secs(5),
        )
        .await
        .is_err());
        assert_eq!(ch.load(Ordering::SeqCst), 0);
        assert_eq!(vh.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn cold_start_relay_releases_lock_on_cancel_and_preserves_total_budget() {
        use axum::{extract::Query, http::StatusCode, routing::get, Router};
        use std::sync::{
            atomic::{AtomicUsize, Ordering},
            Arc,
        };

        let classic_hits = Arc::new(AtomicUsize::new(0));
        let ch = classic_hits.clone();
        let app = Router::new()
            .route(
                "/classic",
                get(move || {
                    let ch = ch.clone();
                    async move {
                        ch.fetch_add(1, Ordering::SeqCst);
                        tokio::time::sleep(Duration::from_secs(5)).await;
                        (StatusCode::OK, "{}".to_string())
                    }
                }),
            )
            .route(
                "/vkeys",
                get(move |Query(params): Query<HashMap<String, String>>| async move {
                    if params.get("word").map(String::as_str) == Some("first") {
                        tokio::time::sleep(Duration::from_secs(5)).await;
                    } else {
                        tokio::time::sleep(Duration::from_millis(20)).await;
                    }
                    (
                        StatusCode::OK,
                        json!({"code":200,"data":[
                            {"mid":"0039MnYb0qxYhV","song":"晴天","singer_list":[{"name":"周杰伦"}],"interval":"4分29秒"}
                        ]})
                        .to_string(),
                    )
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let cu = format!("http://{addr}/classic");
        let vu = format!("http://{addr}/vkeys");
        let client = reqwest::Client::new();
        let router = QqSearchRouter::new();

        // 1. 首个竞速者启动后被取消，等待者接棒且仅一个成为新竞速者
        let c1 = client.clone();
        let r1 = router.clone();
        let (cu1, vu1) = (cu.clone(), vu.clone());
        let h1 = tokio::spawn(async move {
            search_with_router_and_endpoints(
                &c1,
                &r1,
                &json!({"query":"first","limit":2,"cursor":null}),
                &cu1,
                &vu1,
                Duration::from_secs(2),
                Duration::from_secs(2),
                Duration::from_secs(3),
            )
            .await
        });
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert!(router.inner.lock().unwrap().racing);

        let c2 = client.clone();
        let r2 = router.clone();
        let (cu2, vu2) = (cu.clone(), vu.clone());
        let h2 = tokio::spawn(async move {
            search_with_router_and_endpoints(
                &c2,
                &r2,
                &json!({"query":"second","limit":2,"cursor":null}),
                &cu2,
                &vu2,
                Duration::from_secs(2),
                Duration::from_secs(2),
                Duration::from_secs(3),
            )
            .await
        });
        let c3 = client.clone();
        let r3 = router.clone();
        let (cu3, vu3) = (cu.clone(), vu.clone());
        let h3 = tokio::spawn(async move {
            search_with_router_and_endpoints(
                &c3,
                &r3,
                &json!({"query":"third","limit":2,"cursor":null}),
                &cu3,
                &vu3,
                Duration::from_secs(2),
                Duration::from_secs(2),
                Duration::from_secs(3),
            )
            .await
        });
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert_eq!(classic_hits.load(Ordering::SeqCst), 1);

        // 取消首个竞速者（RAII RaceGuard 自动释放竞速锁并唤醒等待者）
        h1.abort();
        let _ = h1.await;

        let res2 = h2.await.unwrap().unwrap();
        let res3 = h3.await.unwrap().unwrap();
        assert_eq!(res2["items"].as_array().unwrap().len(), 1);
        assert_eq!(res3["items"].as_array().unwrap().len(), 1);
        assert_eq!(router.inner.lock().unwrap().preferred_route, Some(SearchRoute::Vkeys));
        assert!(!router.inner.lock().unwrap().racing);
        // 仅一个等待者接棒发起新竞速（classic 总调用 = 1 首次 + 1 接棒 = 2）
        assert_eq!(classic_hits.load(Ordering::SeqCst), 2);
    }
}

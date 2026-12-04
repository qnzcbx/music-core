use super::common;
use serde_json::{json, Value};
use std::time::Duration;

const CLASSIC_SEARCH_URL: &str = "https://c.y.qq.com/soso/fcgi-bin/client_search_cp";
const VKEYS_SEARCH_URL: &str = "https://api.vkeys.cn/v2/music/tencent/search/song";
const CLASSIC_SEARCH_TIMEOUT: Duration = Duration::from_secs(8);
const VKEYS_SEARCH_TIMEOUT: Duration = Duration::from_secs(7);
const TOTAL_SEARCH_TIMEOUT: Duration = Duration::from_secs(16);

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

async fn search_classic(
    client: &reqwest::Client,
    endpoint: &str,
    query: &str,
    limit: u64,
    page: u64,
    timeout: Duration,
) -> Result<Value, String> {
    let data = tokio::time::timeout(
        timeout,
        common::json(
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
        ),
    )
    .await
    .map_err(|_| "upstream_timeout")??;
    match (data["code"].as_i64(), data["code"].as_str()) {
        (Some(401 | 403), _) | (_, Some("401" | "403")) => return Err("access_denied".into()),
        (Some(429), _) | (_, Some("429")) => return Err("upstream_rate_limited".into()),
        (Some(n), _) if n != 0 => return Err("provider_context_rejected".into()),
        (_, Some(s)) if s != "0" => return Err("provider_context_rejected".into()),
        _ => {}
    }
    common::result(
        &data["data"]["song"]["list"],
        &data["data"]["song"]["totalnum"],
        limit,
        page,
        candidate,
    )
}

async fn search_vkeys(
    client: &reqwest::Client,
    endpoint: &str,
    query: &str,
    limit: u64,
    page: u64,
    timeout: Duration,
) -> Result<Value, String> {
    let data = tokio::time::timeout(
        timeout,
        common::json(client.get(endpoint).query(&[
            ("word", query.to_owned()),
            ("page", page.to_string()),
            ("num", limit.to_string()),
        ])),
    )
    .await
    .map_err(|_| "upstream_timeout")??;
    common::check_access(&data)?;
    match (data["code"].as_i64(), data["code"].as_str()) {
        (Some(200), _) | (_, Some("200")) => {}
        (Some(401 | 403), _) | (_, Some("401" | "403")) => return Err("access_denied".into()),
        (Some(429), _) | (_, Some("429")) => return Err("upstream_rate_limited".into()),
        (None, None) => return Err("upstream_invalid_response".into()),
        _ => return Err("upstream_failure".into()),
    }
    let rows = data["data"]
        .as_array()
        .ok_or("upstream_invalid_response")?;
    if rows.iter().any(|row| !row.is_object()) {
        return Err("upstream_invalid_response".into());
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

async fn search_with_endpoints(
    client: &reqwest::Client,
    body: &Value,
    classic_url: &str,
    vkeys_url: &str,
    classic_timeout: Duration,
    vkeys_timeout: Duration,
    total_timeout: Duration,
) -> Result<Value, String> {
    let (query, limit, pinned, page) = parse_search_page(body)?;
    let routes: &[&str] = match pinned {
        Some("classic") => &["classic"],
        Some("vkeys") => &["vkeys"],
        _ => &["classic", "vkeys"],
    };
    tokio::time::timeout(total_timeout, async {
        let mut last = "upstream_failure".to_owned();
        for &route in routes {
            let outcome = if route == "classic" {
                search_classic(client, classic_url, &query, limit, page, classic_timeout).await
            } else {
                search_vkeys(client, vkeys_url, &query, limit, page, vkeys_timeout).await
            };
            match outcome {
                Ok(result) => return Ok(result),
                Err(error) => {
                    if pinned.is_some() || !may_try_another_search_route(&error) {
                        return Err(error);
                    }
                    last = error;
                }
            }
        }
        Err(last)
    })
    .await
    .map_err(|_| "upstream_timeout")?
}

pub async fn search(client: &reqwest::Client, body: &Value) -> Result<Value, String> {
    search_with_endpoints(
        client,
        body,
        CLASSIC_SEARCH_URL,
        VKEYS_SEARCH_URL,
        CLASSIC_SEARCH_TIMEOUT,
        VKEYS_SEARCH_TIMEOUT,
        TOTAL_SEARCH_TIMEOUT,
    )
    .await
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
    async fn search_fallback_respects_empty_limits_and_cursor_pinning() {
        use axum::{http::StatusCode, routing::get, Router};
        use std::sync::{
            atomic::{AtomicUsize, Ordering},
            Arc,
        };

        async fn start_mock(
            classic_mode: &'static str,
            vkeys_mode: &'static str,
        ) -> (String, String, Arc<AtomicUsize>, Arc<AtomicUsize>) {
            let classic_hits = Arc::new(AtomicUsize::new(0));
            let vkeys_hits = Arc::new(AtomicUsize::new(0));
            let ch = classic_hits.clone();
            let vh = vkeys_hits.clone();
            let app = Router::new()
                .route(
                    "/classic",
                    get(move || {
                        let ch = ch.clone();
                        async move {
                            ch.fetch_add(1, Ordering::SeqCst);
                            match classic_mode {
                                "ok" => (
                                    StatusCode::OK,
                                    json!({"code":0,"data":{"song":{"list":[
                                        {"mid":"0039MnYb0qxYhV","title":"晴天","singer":[{"name":"周杰伦"}],"interval":269}
                                    ],"totalnum":5}}})
                                    .to_string(),
                                ),
                                "empty" => (
                                    StatusCode::OK,
                                    json!({"code":0,"data":{"song":{"list":[],"totalnum":0}}})
                                        .to_string(),
                                ),
                                "403" => (StatusCode::FORBIDDEN, String::new()),
                                "429" => (StatusCode::TOO_MANY_REQUESTS, String::new()),
                                "slow" => {
                                    tokio::time::sleep(Duration::from_millis(250)).await;
                                    (StatusCode::OK, "{}".into())
                                }
                                _ => (StatusCode::BAD_GATEWAY, String::new()),
                            }
                        }
                    }),
                )
                .route(
                    "/vkeys",
                    get(move || {
                        let vh = vh.clone();
                        async move {
                            vh.fetch_add(1, Ordering::SeqCst);
                            match vkeys_mode {
                                "ok_full" => (
                                    StatusCode::OK,
                                    json!({"code":200,"data":[
                                        {"mid":"0039MnYb0qxYhV","song":"晴天","singer_list":[{"name":"周杰伦"}],"interval":"4分29秒"},
                                        {"mid":"004Fs2FP1EvZYc","song":"晴天 (Live)","singer_list":[{"name":"周杰伦"}],"interval":"4分9秒"}
                                    ]})
                                    .to_string(),
                                ),
                                "ok_last" => (
                                    StatusCode::OK,
                                    json!({"code":200,"data":[
                                        {"mid":"004Fs2FP1EvZYc","song":"晴天 (Live)","singer_list":[{"name":"周杰伦"}],"interval":"4分9秒"}
                                    ]})
                                    .to_string(),
                                ),
                                _ => (StatusCode::BAD_GATEWAY, String::new()),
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
            )
        }

        let client = reqwest::Client::new();
        let req = |cursor: Value| json!({"query":"晴天","limit":2,"cursor":cursor});

        // 1. Classic 成功与合法空结果都不调用 vkeys
        for mode in ["ok", "empty"] {
            let (cu, vu, ch, vh) = start_mock(mode, "ok_full").await;
            let page = search_with_endpoints(
                &client,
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
            assert_eq!(page["nextCursor"].is_string(), mode == "ok");
        }

        // 2. Classic 403 / 429 立即终止，不回退
        for (mode, expected) in [("403", "access_denied"), ("429", "upstream_rate_limited")] {
            let (cu, vu, ch, vh) = start_mock(mode, "ok_full").await;
            let err = search_with_endpoints(
                &client,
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

        // 3. Classic 502 / 超时回退到 vkeys 并返回绑定游标 vkeys:2:2
        for mode in ["502", "slow"] {
            let (cu, vu, ch, vh) = start_mock(mode, "ok_full").await;
            let page = search_with_endpoints(
                &client,
                &req(Value::Null),
                &cu,
                &vu,
                Duration::from_millis(80),
                Duration::from_secs(2),
                Duration::from_secs(3),
            )
            .await
            .unwrap();
            assert_eq!(ch.load(Ordering::SeqCst), 1);
            assert_eq!(vh.load(Ordering::SeqCst), 1);
            assert_eq!(page["items"].as_array().unwrap().len(), 2);
            assert_eq!(page["nextCursor"], "vkeys:2:2");
        }

        // 4. 分页游标固定来源：Classic 第 2 页失败不切 vkeys，vkeys 第 2 页失败不切 Classic
        let (cu, vu, ch, vh) = start_mock("502", "ok_full").await;
        assert!(search_with_endpoints(
            &client,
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

        let (cu, vu, ch, vh) = start_mock("ok", "ok_last").await;
        let p2 = search_with_endpoints(
            &client,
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

        let (cu, vu, ch, vh) = start_mock("ok", "502").await;
        assert!(search_with_endpoints(
            &client,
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
}

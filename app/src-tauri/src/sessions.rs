use crate::local_audio::LocalAudio;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;

#[derive(Clone)]
pub struct Session {
    pub url: String,
    pub headers: reqwest::header::HeaderMap,
    pub identity: Option<serde_json::Value>,
    pub route: Option<String>,
    pub created: Instant,
    pub expires: Instant,
    pub local: Option<(LocalAudio, &'static str)>,
    pub cancel: CancellationToken,
}

#[derive(Clone)]
pub struct Sessions(pub Arc<Mutex<HashMap<String, Session>>>);

impl Sessions {
    pub fn new() -> Self {
        Self(Arc::new(Mutex::new(HashMap::new())))
    }
    #[cfg(test)]
    pub fn insert(&self, url: String) -> String {
        self.insert_media(crate::provider::Media {
            url,
            headers: reqwest::header::HeaderMap::new(),
        })
    }
    pub fn insert_media(&self, media: crate::provider::Media) -> String {
        self.insert_entry(None, None, media)
    }
    pub fn insert_track_media(
        &self,
        identity: serde_json::Value,
        route: String,
        media: crate::provider::Media,
    ) -> String {
        self.insert_entry(Some(identity), Some(route), media)
    }
    fn insert_entry(
        &self,
        identity: Option<serde_json::Value>,
        route: Option<String>,
        media: crate::provider::Media,
    ) -> String {
        let id = uuid::Uuid::new_v4().simple().to_string();
        let now = Instant::now();
        self.0.lock().unwrap().insert(
            id.clone(),
            Session {
                url: media.url,
                local: None,
                headers: media.headers,
                identity,
                route,
                created: now,
                expires: now + Duration::from_secs(120),
                cancel: CancellationToken::new(),
            },
        );
        id
    }
    /// 返回与目标曲目身份一致的最新活跃播放会话（仅限进程内内存，不持久化）。
    pub fn active_for_identity(
        &self,
        identity: &serde_json::Value,
    ) -> Option<(crate::provider::Media, String)> {
        self.prune();
        let sessions = self.0.lock().unwrap();
        let now = Instant::now();
        sessions
            .values()
            .filter(|session| {
                session.local.is_none()
                    && !session.cancel.is_cancelled()
                    && session.expires > now
                    && session.identity.as_ref() == Some(identity)
            })
            .max_by_key(|session| session.created)
            .map(|session| {
                (
                    crate::provider::Media {
                        url: session.url.clone(),
                        headers: session.headers.clone(),
                    },
                    session
                        .route
                        .clone()
                        .unwrap_or_else(|| "playback".to_owned()),
                )
            })
    }
    pub fn insert_local(&self, path: std::path::PathBuf, mime: &'static str) -> String {
        self.insert_local_entry(None, LocalAudio::Path(path), mime)
    }
    pub fn insert_track_local(
        &self,
        identity: serde_json::Value,
        path: std::path::PathBuf,
        mime: &'static str,
    ) -> String {
        self.insert_local_entry(Some(identity), LocalAudio::Path(path), mime)
    }
    pub(crate) fn insert_local_entry(
        &self,
        identity: Option<serde_json::Value>,
        audio: LocalAudio,
        mime: &'static str,
    ) -> String {
        let id = uuid::Uuid::new_v4().simple().to_string();
        let mut sessions = self.0.lock().unwrap();
        let local = sessions
            .iter()
            .filter(|(_, session)| session.local.is_some());
        if local.clone().count() >= 16 {
            if let Some(oldest) = local
                .min_by_key(|(_, session)| session.created)
                .map(|(id, _)| id.clone())
            {
                if let Some(session) = sessions.remove(&oldest) {
                    session.cancel.cancel();
                }
            }
        }
        let now = Instant::now();
        let route = identity.as_ref().map(|_| "downloaded".to_owned());
        sessions.insert(
            id.clone(),
            Session {
                url: String::new(),
                headers: Default::default(),
                identity,
                route,
                created: now,
                local: Some((audio, mime)),
                expires: now,
                cancel: CancellationToken::new(),
            },
        );
        id
    }
    pub fn get(&self, id: &str) -> Option<Session> {
        self.prune();
        self.0.lock().unwrap().get(id).cloned()
    }
    pub fn renew(&self, id: &str) -> bool {
        self.prune();
        if let Some(session) = self.0.lock().unwrap().get_mut(id) {
            session.expires = Instant::now() + Duration::from_secs(120);
            true
        } else {
            false
        }
    }
    pub fn close(&self, id: &str) {
        if let Some(session) = self.0.lock().unwrap().remove(id) {
            session.cancel.cancel();
        }
    }
    #[cfg(target_os = "android")]
    pub(crate) fn close_android_file(&self, key: &str) {
        self.0.lock().unwrap().retain(|_, session| {
            let matches =
                matches!(&session.local, Some((LocalAudio::Android(file), _)) if file.key == key);
            if matches {
                session.cancel.cancel();
            }
            !matches
        });
    }
    pub fn close_all(&self) {
        for (_, session) in self.0.lock().unwrap().drain() {
            session.cancel.cancel();
        }
    }
    pub fn prune(&self) {
        self.0.lock().unwrap().retain(|_, session| {
            if session.local.is_some() || session.expires > Instant::now() {
                true
            } else {
                session.cancel.cancel();
                false
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn released_and_invalid_sessions_are_unavailable() {
        let sessions = Sessions::new();
        assert!(sessions.get("invalid").is_none());
        let id = sessions.insert("https://example.invalid".into());
        let active = sessions.get(&id).unwrap();
        sessions.close(&id);
        assert!(active.cancel.is_cancelled());
        assert!(sessions.get(&id).is_none());
        assert!(!sessions.renew(&id));
    }

    #[test]
    fn active_session_matches_exact_track_identity_and_ignores_closed() {
        let sessions = Sessions::new();
        let target = serde_json::json!({"providerId": "qq", "platformId": "000TumlX3KJAyl"});
        let other = serde_json::json!({"providerId": "qq", "platformId": "0039MnYb0qxYhV"});
        let other_id = sessions.insert_track_media(
            other,
            "vkeys".into(),
            crate::provider::Media {
                url: "https://isure6.stream.qqmusic.qq.com/other.m4a".into(),
                headers: reqwest::header::HeaderMap::new(),
            },
        );
        assert!(sessions.active_for_identity(&target).is_none());
        let id = sessions.insert_track_media(
            target.clone(),
            "tang".into(),
            crate::provider::Media {
                url: "https://isure6.stream.qqmusic.qq.com/target.flac".into(),
                headers: reqwest::header::HeaderMap::new(),
            },
        );
        let (media, route) = sessions.active_for_identity(&target).unwrap();
        assert_eq!(route, "tang");
        assert!(media.url.ends_with("/target.flac"));
        sessions.close(&id);
        assert!(sessions.active_for_identity(&target).is_none());
        sessions.close(&other_id);
    }
}

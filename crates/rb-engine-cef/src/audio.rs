//! Audible-tab detection from DevTools events. Pure, so it is unit-tested
//! without CEF.
//!
//! CEF's `AudioHandler` cannot be used for this: it is a capture API, and the
//! browser's own audio output is muted while it captures. Instead each tab
//! enables the `WebAudio` and `Media` CDP domains and we track:
//! - Web Audio contexts in the `running` state (games, synths, sites like a
//!   motorbike engine sound);
//! - media players (`<audio>`, `<video>`) between play and pause/end.
//!
//! A running context or playing element is counted as audible even if it is
//! silent. That errs on the side of keeping a tab awake, which is the safe
//! side: freezing a tab that was making sound would break it for the user.

use serde_json::Value;
use std::collections::HashSet;
use std::time::{Duration, Instant};

/// A tab stays "audible" this long after its last sound stops, like
/// Chromium's own "recently audible" state. It also bridges event batches
/// that split a looping track's end and restart (seen once a tab is hidden).
pub const QUIET_GRACE: Duration = Duration::from_secs(15);

#[derive(Debug, Default)]
pub struct AudioTracker {
    running_contexts: HashSet<String>,
    playing_players: HashSet<String>,
    /// What was last reported to the core.
    reported: bool,
    /// When sound last stopped, while `reported` is still true.
    quiet_since: Option<Instant>,
}

impl AudioTracker {
    /// Feed one CDP event. Returns `Some(true)` when the tab becomes audible.
    /// Becoming silent is reported later, by [`Self::poll`].
    pub fn on_event(&mut self, method: &str, params: &Value, now: Instant) -> Option<bool> {
        match method {
            "WebAudio.contextCreated" | "WebAudio.contextChanged" => {
                let context = &params["context"];
                if let Some(id) = context["contextId"].as_str() {
                    if context["contextState"].as_str() == Some("running") {
                        self.running_contexts.insert(id.to_owned());
                    } else {
                        self.running_contexts.remove(id);
                    }
                }
            }
            "WebAudio.contextWillBeDestroyed" => {
                if let Some(id) = params["contextId"].as_str() {
                    self.running_contexts.remove(id);
                }
            }
            "Media.playerEventsAdded" => {
                let id = params["playerId"].as_str()?;
                // Replay the batch in order: a looping track sends kEnded,
                // kSeek, then kPipelineStateChange(kPlaying) in one batch
                // (seen in spike runs on CEF 158), and must stay "playing".
                for event in params["events"].as_array().into_iter().flatten() {
                    // `value` is itself JSON text, e.g. {"event":"kPause"}.
                    let value = event["value"].as_str().unwrap_or_default();
                    let Ok(value) = serde_json::from_str::<Value>(value) else {
                        continue;
                    };
                    let playing = match value["event"].as_str().unwrap_or_default() {
                        "kPlay" => Some(true),
                        "kPause" | "kEnded" | "kWebMediaPlayerDestroyed" => Some(false),
                        "kPipelineStateChange" => match value["pipeline_state"].as_str() {
                            Some("kPlaying") => Some(true),
                            Some(
                                "kSuspending" | "kSuspended" | "kStopping" | "kStopped" | "kError",
                            ) => Some(false),
                            _ => None,
                        },
                        _ => None,
                    };
                    match playing {
                        Some(true) => {
                            self.playing_players.insert(id.to_owned());
                        }
                        Some(false) => {
                            self.playing_players.remove(id);
                        }
                        None => {}
                    }
                }
            }
            _ => return None,
        }
        let active = !self.running_contexts.is_empty() || !self.playing_players.is_empty();
        if active {
            self.quiet_since = None;
            if !self.reported {
                self.reported = true;
                return Some(true);
            }
        } else if self.reported && self.quiet_since.is_none() {
            self.quiet_since = Some(now);
        }
        None
    }

    /// Returns `Some(false)` once the tab has been silent for [`QUIET_GRACE`].
    pub fn poll(&mut self, now: Instant) -> Option<bool> {
        let quiet_since = self.quiet_since?;
        if now.duration_since(quiet_since) < QUIET_GRACE {
            return None;
        }
        self.quiet_since = None;
        self.reported = false;
        Some(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ctx(id: &str, state: &str) -> Value {
        json!({ "context": { "contextId": id, "contextType": "realtime", "contextState": state } })
    }

    fn batch(events: &[Value]) -> Value {
        let events: Vec<Value> = events
            .iter()
            .map(|v| json!({ "timestamp": 1.0, "value": v.to_string() }))
            .collect();
        json!({ "playerId": "p1", "events": events })
    }

    fn pipeline(state: &str) -> Value {
        json!({ "event": "kPipelineStateChange", "pipeline_state": state })
    }

    #[test]
    fn web_audio_contexts_with_grace() {
        let t0 = Instant::now();
        let mut t = AudioTracker::default();
        let ev = |t: &mut AudioTracker, m: &str, p: Value, at: Instant| t.on_event(m, &p, at);
        assert_eq!(
            ev(&mut t, "WebAudio.contextCreated", ctx("a", "suspended"), t0),
            None
        );
        assert_eq!(
            ev(&mut t, "WebAudio.contextChanged", ctx("a", "running"), t0),
            Some(true)
        );
        assert_eq!(
            ev(&mut t, "WebAudio.contextCreated", ctx("b", "running"), t0),
            None
        );
        assert_eq!(
            ev(&mut t, "WebAudio.contextChanged", ctx("a", "suspended"), t0),
            None
        );
        let destroyed = json!({ "contextId": "b" });
        assert_eq!(
            ev(&mut t, "WebAudio.contextWillBeDestroyed", destroyed, t0),
            None
        );
        // Silent now, but still reported audible during the grace period.
        assert_eq!(t.poll(t0 + Duration::from_secs(5)), None);
        assert_eq!(t.poll(t0 + QUIET_GRACE), Some(false));
        assert_eq!(t.poll(t0 + QUIET_GRACE * 2), None);
    }

    #[test]
    fn sound_resuming_within_grace_never_reports_silence() {
        let t0 = Instant::now();
        let mut t = AudioTracker::default();
        let play = batch(&[pipeline("kPlaying")]);
        assert_eq!(t.on_event("Media.playerEventsAdded", &play, t0), Some(true));
        // Hidden tab: a loop's end and restart arrive in separate batches.
        let ended = batch(&[json!({ "event": "kEnded" })]);
        assert_eq!(t.on_event("Media.playerEventsAdded", &ended, t0), None);
        let t1 = t0 + Duration::from_secs(1);
        assert_eq!(t.on_event("Media.playerEventsAdded", &play, t1), None);
        assert_eq!(t.poll(t0 + QUIET_GRACE * 2), None);
    }

    #[test]
    fn media_players() {
        let t0 = Instant::now();
        let mut t = AudioTracker::default();
        let created = batch(&[
            json!({ "event": "kWebMediaPlayerCreated" }),
            json!({ "event": "kLoad" }),
        ]);
        assert_eq!(t.on_event("Media.playerEventsAdded", &created, t0), None);
        let play = batch(&[
            json!({ "event": "kPlay" }),
            pipeline("kResuming"),
            pipeline("kPlaying"),
        ]);
        assert_eq!(t.on_event("Media.playerEventsAdded", &play, t0), Some(true));
        // A loop restarting in one batch must not count as stopping.
        let looped = batch(&[
            json!({ "event": "kEnded" }),
            json!({ "event": "kSeek" }),
            pipeline("kSeeking"),
            pipeline("kPlaying"),
        ]);
        assert_eq!(t.on_event("Media.playerEventsAdded", &looped, t0), None);
        assert_eq!(t.poll(t0 + QUIET_GRACE), None);
        let pause = batch(&[json!({ "event": "kPause" })]);
        assert_eq!(t.on_event("Media.playerEventsAdded", &pause, t0), None);
        assert_eq!(t.poll(t0 + QUIET_GRACE), Some(false));
        assert_eq!(
            t.on_event("Media.playerEventsAdded", &json!({ "events": [] }), t0),
            None
        );
    }

    #[test]
    fn unrelated_events() {
        let t0 = Instant::now();
        let mut t = AudioTracker::default();
        assert_eq!(t.on_event("Page.frameNavigated", &json!({}), t0), None);
        assert_eq!(t.on_event("Media.playersCreated", &json!({}), t0), None);
        assert_eq!(t.poll(t0), None);
    }
}

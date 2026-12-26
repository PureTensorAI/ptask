//! POST /tg/callback — execute a Telegram inline-button tap.
//!
//! The accountability nudges carry a Done / Snooze 3d / Dismiss inline
//! keyboard (v2.2.0) — the triage loop's missing actuator. The bot is
//! @hal_nexus_bot, whose `getUpdates` stream is owned by nexus; a second
//! poller would 409 and steal conversational updates, so nexus forwards
//! `pt*:` callback queries here and answers the tap with our result.
//!
//! Idempotent per tap: the Telegram callback id becomes the journal event
//! uuid, so a retried forward of the same tap is a no-op.
//!
//! Every verb is journaled as the operator's tap (`telegram`,
//! `operator@telegram`), so only a client named in `$PTASK_TG_FORWARDERS` may
//! post here; approval verbs additionally need `$PTASK_TG_APPROVAL_BUTTONS`,
//! the switch that puts decide buttons on the pings in the first place.

use crate::AppState;
use axum::Router;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Json};
use axum::routing::post;
use ptask_core::event_log::EventCtx;
use ptask_core::tokens::Scope;
use serde::Deserialize;

pub fn router() -> Router<AppState> {
    Router::new().route("/tg/callback", post(callback))
}

#[derive(Debug, Deserialize)]
pub struct CallbackReq {
    /// Raw callback_data: `ptdone:<uuid>[:<occurrence>]` | `ptsnooze:<uuid>` |
    /// `ptdismiss:<uuid>`
    /// or `ptapprove:AP-n` / `ptreject:AP-n`.
    pub data: String,
    /// Telegram callback query id — the idempotency key for this tap.
    pub callback_id: String,
    /// Telegram user/chat id of the person who tapped. Required for
    /// approval verbs (must match the configured operator chat).
    #[serde(default)]
    pub from_id: Option<i64>,
}

fn err(status: StatusCode, msg: &str) -> axum::response::Response {
    (status, Json(serde_json::json!({"error": msg}))).into_response()
}

async fn callback(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<CallbackReq>,
) -> impl IntoResponse {
    crate::blocking::db_response(move || callback_blocking(state, headers, req)).await
}

fn callback_blocking(
    state: AppState,
    headers: HeaderMap,
    req: CallbackReq,
) -> axum::response::Response {
    let identity = match crate::auth::authenticate(&state.db, &state.auth, &headers, Scope::Write) {
        Ok(id) => id,
        Err(resp) => return resp,
    };
    let from_forwarder = state.tg_forwarders.iter().any(|n| n == &identity.client_id);
    let Some((verb, rest)) = req.data.split_once(':') else {
        return err(StatusCode::BAD_REQUEST, "malformed callback data");
    };
    if matches!(verb, "ptapprove" | "ptreject") {
        return approval_callback(&state, &identity, verb, rest, &req);
    }
    if !matches!(verb, "ptdone" | "ptsnooze" | "ptdismiss") {
        return err(StatusCode::BAD_REQUEST, "unknown callback verb");
    }
    if req.callback_id.is_empty() {
        return err(StatusCode::BAD_REQUEST, "callback_id must be non-empty");
    }
    // A Done button for a recurring task also names its occurrence.
    let (uuid, occurrence) = match (verb, rest.split_once(':')) {
        ("ptdone", Some((uuid, token))) => (uuid, Some(token)),
        _ => (rest, None),
    };

    // A non-forwarder's key is namespaced by its client id, so it can never
    // pre-claim (and so swallow) the callback id of the operator's real tap.
    let event_uuid = if from_forwarder {
        format!("tg-cb:{}", req.callback_id)
    } else {
        format!("tg-cb:{}:{}", identity.client_id, req.callback_id)
    };
    let already = match ptask_core::event_log::get_by_uuid(&state.db, &event_uuid) {
        Ok(found) => found.is_some(),
        Err(e) => return err(StatusCode::INTERNAL_SERVER_ERROR, &format!("{}", e)),
    };

    let task = match ptask_core::tasks::task_by_handle(&state.db, uuid) {
        Ok(t) => t,
        Err(_) => return err(StatusCode::NOT_FOUND, "task not found"),
    };
    let pt_id = task.pt_id.clone().unwrap_or_else(|| task.id.clone());

    if already {
        return (
            StatusCode::OK,
            Json(serde_json::json!({
                "ok": true, "duplicate": true, "verb": verb, "pt_id": pt_id,
            })),
        )
            .into_response();
    }

    if verb == "ptdone" {
        match ptask_core::tasks::current_occurrence_token(&state.db, &task.id) {
            Err(e) => return err(StatusCode::INTERNAL_SERVER_ERROR, &format!("{}", e)),
            // Not recurring: there is only one occurrence to close.
            Ok(None) => {}
            Ok(Some(current)) if occurrence == Some(current.as_str()) => {}
            // Telegram keeps the button after it is tapped and long after the
            // occurrence it was sent for is over; closing "the task" now
            // would close the next occurrence.
            Ok(Some(_)) if occurrence.is_some() => {
                return err(
                    StatusCode::CONFLICT,
                    &format!(
                        "this Done button is for an earlier occurrence of {pt_id}, which has \
                         already been closed or changed; nothing was changed"
                    ),
                );
            }
            // An older button carries no occurrence, so it cannot say which
            // one it was for. Refusing is the safe answer for a recurring task.
            Ok(Some(_)) => {
                return err(
                    StatusCode::CONFLICT,
                    &format!(
                        "this Done button does not say which occurrence of {pt_id} it was for; \
                         nothing was changed. Use the newest reminder, or mark it done in pTask"
                    ),
                );
            }
        }
    }

    // A configured forwarder relays the operator's tap, so Telegram is the
    // acting surface. Any other write client is journaled as itself: holding a
    // write token must not let a caller pass its action off as the operator's.
    let actor = if from_forwarder {
        "telegram".to_string()
    } else {
        tracing::warn!(
            client = %identity.client_id,
            "telegram tap from a client outside PTASK_TG_FORWARDERS; journaled as that client"
        );
        format!("telegram via {}", identity.client_id)
    };
    let ctx = EventCtx {
        actor,
        source: "tg-callback".into(),
        event_uuid: Some(event_uuid),
        command: None,
    };
    let result = match verb {
        "ptdone" => {
            ptask_core::tasks::mark_done(&state.db, &task, &ctx).map(|outcome| match outcome {
                ptask_core::tasks::DoneOutcome::Completed => "done".to_string(),
                ptask_core::tasks::DoneOutcome::Advanced { next_deadline } => {
                    format!("advanced:{next_deadline}")
                }
            })
        }
        "ptdismiss" => {
            ptask_core::tasks::dismiss(&state.db, &task.id, &ctx).map(|_| "dismissed".to_string())
        }
        "ptsnooze" => match snooze_until_3d() {
            Ok(until) => ptask_core::tasks::snooze(&state.db, &task.id, &until, &ctx)
                .map(|_| "snoozed".to_string()),
            Err(e) => Err(e),
        },
        _ => unreachable!(),
    };
    match result {
        Ok(outcome) => {
            tracing::info!(
                target: "ptask::tg",
                verb, pt_id = %pt_id, outcome = %outcome,
                "inline-button action executed"
            );
            (
                StatusCode::OK,
                Json(serde_json::json!({
                    "ok": true, "verb": verb, "pt_id": pt_id,
                    "outcome": outcome,
                    "title": task.title.chars().take(80).collect::<String>(),
                })),
            )
                .into_response()
        }
        Err(e) => err(StatusCode::UNPROCESSABLE_ENTITY, &format!("{}", e)),
    }
}

fn approval_callback(
    state: &AppState,
    identity: &ptask_core::tokens::Identity,
    verb: &str,
    ap_id: &str,
    req: &CallbackReq,
) -> axum::response::Response {
    if req.callback_id.is_empty() {
        return err(StatusCode::BAD_REQUEST, "callback_id must be non-empty");
    }
    // pTask only offers decide buttons when this switch is on; without it a
    // forwarder (or anyone holding its token) could decide by naming any AP-n.
    if !state.tg_approval_buttons {
        return err(
            StatusCode::FORBIDDEN,
            "approval taps are disabled (PTASK_TG_APPROVAL_BUTTONS is off)",
        );
    }
    let allowed = state.tg_forwarders.iter().any(|n| n == &identity.client_id);
    let operator_chat = state.notify.telegram_chat_id;
    let from_ok = match (req.from_id, operator_chat) {
        (Some(from), Some(chat)) => from == chat,
        _ => false,
    };
    if !allowed || !from_ok {
        return err(
            StatusCode::FORBIDDEN,
            "approval taps require a configured forwarder and the operator chat id",
        );
    }

    let event_uuid = format!("tg-cb:{}", req.callback_id);
    let already = match ptask_core::event_log::get_by_uuid(&state.db, &event_uuid) {
        Ok(found) => found.is_some(),
        Err(e) => return err(StatusCode::INTERNAL_SERVER_ERROR, &format!("{}", e)),
    };
    if already {
        return (
            StatusCode::OK,
            Json(serde_json::json!({
                "ok": true, "duplicate": true, "verb": verb, "id": ap_id,
            })),
        )
            .into_response();
    }

    let decision = match verb {
        "ptapprove" => ptask_core::approvals::Decision::Approve,
        "ptreject" => ptask_core::approvals::Decision::Reject,
        _ => return err(StatusCode::BAD_REQUEST, "unknown callback verb"),
    };
    // Re-check what the ping could show. Pings from older builds carried
    // buttons under looser rules (an 800-char cut, no bidi check), so the
    // button's existence proves nothing. Rejecting stays one tap.
    if decision == ptask_core::approvals::Decision::Approve {
        let ap = match ptask_core::approvals::get(&state.db, ap_id) {
            Ok(ap) => ap,
            Err(ptask_core::Error::Approval(ptask_core::approvals::ApprovalError::NotFound(
                msg,
            ))) => return err(StatusCode::NOT_FOUND, &msg),
            Err(e) => {
                tracing::warn!(
                    target: "ptask::tg",
                    error = %e,
                    id = ap_id,
                    "approval lookup failed before telegram approve"
                );
                return err(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "approval lookup failed; retry in the inbox",
                );
            }
        };
        if !ptask_notify::tap_decidable(&ap) {
            return err(
                StatusCode::FORBIDDEN,
                "this request cannot be approved from Telegram: the ping could not show the \
                 whole payload faithfully; review in the inbox",
            );
        }
    }
    let ctx = EventCtx {
        actor: "operator@telegram".into(),
        source: "tg-callback".into(),
        event_uuid: Some(event_uuid),
        command: None,
    };
    match ptask_core::approvals::decide(
        &state.db,
        ap_id,
        decision,
        ptask_core::approvals::DecidedVia::Telegram,
        None,
        &ctx,
    ) {
        Ok(ap) => (
            StatusCode::OK,
            Json(serde_json::json!({
                "ok": true, "verb": verb, "id": ap.ap_id(), "status": ap.status,
                "message": format!("{} {} by the operator", ap.ap_id(), ap.status),
            })),
        )
            .into_response(),
        Err(e) => err(StatusCode::UNPROCESSABLE_ENTITY, &format!("{}", e)),
    }
}

/// Now + 3 days, RFC3339 UTC — matches the "Snooze 3d" button label.
fn snooze_until_3d() -> ptask_core::Result<String> {
    let now = ptask_core::dates::now_in_operator_tz()?;
    let until = now
        .checked_add(ptask_core::jiff::Span::new().days(3))
        .map_err(|e| ptask_core::Error::Other(format!("snooze date math: {}", e)))?;
    Ok(ptask_core::dates::format_iso(
        &until.with_time_zone(ptask_core::jiff::tz::TimeZone::UTC),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ptask_core::approvals::{PayloadSource, RequestInput};
    use ptask_core::config::{AuthConfig, DispatchCfg, WebhookConfig};
    use ptask_core::tokens::Identity;

    fn test_state() -> (tempfile::TempDir, AppState) {
        let dir = tempfile::tempdir().unwrap();
        let db = ptask_core::Db::open(dir.path().join("t.db")).unwrap();
        let notify = DispatchCfg {
            telegram_chat_id: Some(42),
            ..Default::default()
        };
        let state = AppState::new(db, AuthConfig::default(), WebhookConfig::default()).with_notify(
            notify,
            vec!["forwarder".into()],
            true,
        );
        (dir, state)
    }

    fn forwarder() -> Identity {
        Identity {
            client_id: "forwarder".into(),
            scope: Scope::Write,
        }
    }

    #[test]
    fn approval_callback_refuses_non_tap_decidable_approve() {
        let (_dir, state) = test_state();
        let ap = ptask_core::approvals::request(
            &state.db,
            RequestInput {
                kind: "email".into(),
                title: "pay".into(),
                request_note: None,
                payload: PayloadSource::File {
                    bytes: "pay 400\u{202E}9000".into(),
                    name: None,
                    reference: None,
                },
                task_pt_id: None,
                expires_in: None,
            },
            &EventCtx::test(),
        )
        .unwrap()
        .approval;
        let req = CallbackReq {
            data: format!("ptapprove:{}", ap.ap_id()),
            callback_id: "cb-hazard".into(),
            from_id: Some(42),
        };
        let resp = approval_callback(&state, &forwarder(), "ptapprove", &ap.ap_id(), &req);
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);
        assert_eq!(
            ptask_core::approvals::get(&state.db, &ap.ap_id())
                .unwrap()
                .status,
            "pending"
        );
    }

    #[test]
    fn approval_callback_returns_404_when_approval_missing() {
        let (_dir, state) = test_state();
        let req = CallbackReq {
            data: "ptapprove:AP-99999".into(),
            callback_id: "cb-missing".into(),
            from_id: Some(42),
        };
        let resp = approval_callback(&state, &forwarder(), "ptapprove", "AP-99999", &req);
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    }

    #[test]
    fn approval_callback_fails_closed_when_lookup_errors() {
        let (_dir, state) = test_state();
        state
            .db
            .with_conn(|c| Ok(c.execute_batch("DROP TABLE approvals;")?))
            .unwrap();
        let req = CallbackReq {
            data: "ptapprove:AP-1".into(),
            callback_id: "cb-err".into(),
            from_id: Some(42),
        };
        let resp = approval_callback(&state, &forwarder(), "ptapprove", "AP-1", &req);
        assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
    }
}

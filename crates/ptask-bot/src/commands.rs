//! Command surface + dispatchers.

use crate::telegram::{Bot, ChatId, Message};
use anyhow::Result;
use ptask_core::Db;
use ptask_core::event_log::{self, CommandFingerprint, EventCtx, ReplayCheck};
use ptask_core::tasks::DoneOutcome;
use tracing::info;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PtCommand {
    Add(String),
    List(String),
    Done(String),
    Next(String),
    Help,
}

impl PtCommand {
    pub fn descriptions() -> &'static str {
        "pTask commands. PT-N IDs are sticky — share them in any chat.\n\
         /add <text> — Quick-add a new task. Inline tokens: @label #project p1..p5 ~Nm //desc, a YYYY-MM-DD deadline, every <rule>.\n\
         /list [filter] — List tasks. Optional Todoist-style filter DSL.\n\
         /done <query> — Mark done by PT-N or title substring. Recurring tasks advance in place.\n\
         /next [N] — DAG-ready tasks (all dependencies satisfied).\n\
         /help — Show this help."
    }

    pub fn parse_message(text: &str) -> Option<Self> {
        let text = text.trim();
        let (head, rest) = split_command(text)?;
        let name = head.split('@').next().unwrap_or(head).to_ascii_lowercase();
        let rest = rest.trim().to_string();
        match name.as_str() {
            "add" => Some(Self::Add(rest)),
            "list" => Some(Self::List(rest)),
            "done" => Some(Self::Done(rest)),
            "next" => Some(Self::Next(rest)),
            "help" | "start" => Some(Self::Help),
            _ => None,
        }
    }
}

fn split_command(text: &str) -> Option<(&str, &str)> {
    let without_slash = text.strip_prefix('/')?;
    let first_space = without_slash
        .char_indices()
        .find_map(|(idx, ch)| ch.is_whitespace().then_some(idx));
    match first_space {
        Some(idx) => Some((&without_slash[..idx], &without_slash[idx..])),
        None => Some((without_slash, "")),
    }
}

pub async fn dispatch_message(bot: Bot, msg: Message, db: Db) -> Result<()> {
    let Some(text) = msg.text() else {
        return Ok(());
    };
    let Some(cmd) = PtCommand::parse_message(text) else {
        return Ok(());
    };
    dispatch(bot, msg, cmd, db).await
}

pub async fn dispatch(bot: Bot, msg: Message, cmd: PtCommand, db: Db) -> Result<()> {
    let chat_id = msg.chat.id;
    info!(
        target: "ptask::bot",
        chat_id = chat_id.0,
        cmd = ?cmd,
        "command received"
    );
    match cmd {
        PtCommand::Help => send(&bot, chat_id, help_text()).await?,
        PtCommand::Add(text) => {
            send(
                &bot,
                chat_id,
                mutation_reply(&db, chat_id, msg.message_id, "add", &text),
            )
            .await?
        }
        PtCommand::List(filter) => handle_list(&bot, chat_id, &db, &filter).await?,
        PtCommand::Done(query) => {
            send(
                &bot,
                chat_id,
                mutation_reply(&db, chat_id, msg.message_id, "done", &query),
            )
            .await?
        }
        PtCommand::Next(rest) => handle_next(&bot, chat_id, &db, &rest).await?,
    }
    Ok(())
}

/// `/help` reply. The `/add` example's date is a week out, computed at
/// send time: a fixed date goes stale, and quick-add keeps a past date as
/// title text, so the example would stop demonstrating the deadline token.
fn help_text() -> String {
    let example_date = ptask_core::dates::now_in_operator_tz()
        .ok()
        .and_then(|now| {
            now.date()
                .checked_add(ptask_core::jiff::Span::new().days(7))
                .ok()
        })
        .map(|d| d.to_string())
        .unwrap_or_else(|| "2099-01-31".into());
    format!(
        "{}\n\nExamples:\n  /add Buy bread {example_date} @home p1 ~30m\n  /list today | overdue\n  /done PT-42\n  /next",
        PtCommand::descriptions()
    )
}

/// Telegram can redeliver a message until the next poll acknowledges it.
fn mutation_reply(db: &Db, chat: ChatId, message_id: i64, verb: &str, text: &str) -> String {
    let key = format!("tg-msg:{}:{message_id}", chat.0);
    let ctx = EventCtx {
        actor: "telegram".into(),
        source: "bot".into(),
        event_uuid: Some(key.clone()),
        command: Some(CommandFingerprint::new(verb, text)),
    };
    let check = ReplayCheck {
        actor: &ctx.actor,
        task_uuid: None,
        command: ctx.command.as_ref(),
        event_types: if verb == "add" {
            &["task.created"]
        } else {
            &["task.completed", "task.recurrence_advanced"]
        },
    };
    let replay = || -> Result<Option<String>> {
        Ok(event_log::check_replay(db, &key, &check)?.map(|e| {
            format!(
                "✓ already applied: /{verb} (task {})",
                e.task_uuid.as_deref().unwrap_or("?")
            )
        }))
    };
    match replay() {
        Ok(Some(reply)) => return reply,
        Err(e) => return format!("{verb} failed: {e}"),
        Ok(None) => {}
    }
    let result = if verb == "add" {
        add_reply(db, text, &ctx)
    } else {
        done_reply(db, text, &ctx)
    };
    match result {
        Ok(reply) => reply,
        // Another poller may have won after the initial journal read.
        Err(e) => match replay() {
            Ok(Some(reply)) => reply,
            _ => format!("{verb} failed: {e}"),
        },
    }
}

fn add_reply(db: &Db, text: &str, ctx: &EventCtx) -> Result<String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok("usage: /add <quick-add text>".into());
    }
    let q = match ptask_core::quickadd::parse(trimmed) {
        Ok(q) => q,
        Err(e) => return Ok(format!("parse failed: {e}")),
    };
    let (new, ext) = q.task_parts("telegram");
    let t = ptask_core::tasks::create_with_extensions(db, new, ext, ctx)?;
    let pt = t.pt_id.as_deref().unwrap_or("?");
    let mut msg = format!("✓ {} {}", pt, t.title);
    if let Some(d) = &t.deadline {
        msg.push_str(&format!("\n  due: {}", d));
    }
    if let Some(rec) = &q.recurrence {
        msg.push_str(&format!("\n  recurring: {}", rec.original_input));
    }
    Ok(msg)
}

async fn handle_list(bot: &Bot, chat_id: ChatId, db: &Db, filter: &str) -> Result<()> {
    send(bot, chat_id, list_reply(db, filter)).await
}

/// The `/list` reply text. Every outcome, a bad filter included, is a
/// message: the bot confirms an update only on the next poll, so a crash
/// here would replay the same update on every restart.
fn list_reply(db: &Db, filter: &str) -> String {
    let expr = if filter.trim().is_empty() {
        None
    } else {
        match ptask_core::filter::parse(filter) {
            Ok(e) => Some(e),
            Err(e) => return format!("filter parse failed: {}", e),
        }
    };
    // Open tasks only, filter or not: the DSL has no status predicate, so a
    // filter with no status let done/dismissed rows crowd out open ones.
    let rows =
        match ptask_core::tasks::list_with_filter(db, expr.as_ref(), Some("pending"), None, 20) {
            Ok(r) => r,
            Err(e) => return format!("list failed: {}", e),
        };
    if rows.is_empty() {
        return "no tasks".into();
    }
    let mut out = String::new();
    for t in &rows {
        let pt = t.pt_id.as_deref().unwrap_or("?");
        let label = ptask_core::priority::label(t.priority);
        out.push_str(&format!("{} [{}] {}\n", pt, label, t.title));
    }
    out.push_str(&format!("\n{} task(s)", rows.len()));
    out
}

fn done_reply(db: &Db, query: &str, ctx: &EventCtx) -> Result<String> {
    let q = query.trim();
    if q.is_empty() {
        return Ok("usage: /done <PT-N | substring>".into());
    }
    let task = ptask_core::tasks::resolve(db, q)?;
    let pt = task.pt_id.as_deref().unwrap_or("?");
    Ok(match ptask_core::tasks::mark_done(db, &task, ctx)? {
        DoneOutcome::Completed => format!("✓ done: {} {}", pt, task.title),
        DoneOutcome::Advanced { next_deadline } => format!(
            "↻ advanced: {} {}\n  next: {}",
            pt, task.title, next_deadline
        ),
    })
}

fn next_limit(rest: &str) -> Option<usize> {
    match rest.trim() {
        "" => Some(10),
        arg => arg
            .parse::<usize>()
            .ok()
            .filter(|n| *n > 0)
            .map(|n| n.min(50)),
    }
}

#[cfg(test)]
#[test]
fn next_limit_distinguishes_missing_from_invalid() {
    assert_eq!(next_limit(""), Some(10));
    assert_eq!(next_limit(" 3 "), Some(3));
    assert_eq!(next_limit("100"), Some(50));
    for arg in ["0", "two", "-1", "2 3"] {
        assert_eq!(next_limit(arg), None);
    }
}

async fn handle_next(bot: &Bot, chat_id: ChatId, db: &Db, rest: &str) -> Result<()> {
    let Some(limit) = next_limit(rest) else {
        send(bot, chat_id, "usage: /next [positive task count]").await?;
        return Ok(());
    };
    let (rows, total) = match ptask_core::dag::next_page(db, limit) {
        Ok(r) => r,
        Err(e) => {
            send(bot, chat_id, format!("next failed: {}", e)).await?;
            return Ok(());
        }
    };
    if rows.is_empty() {
        send(bot, chat_id, "no ready tasks").await?;
        return Ok(());
    }
    let mut out = String::new();
    for t in &rows {
        let pt = t.pt_id.as_deref().unwrap_or("?");
        let label = ptask_core::priority::label(t.priority);
        out.push_str(&format!("{} [{}] {}\n", pt, label, t.title));
    }
    out.push_str(&format!("\n{} of {total} ready", rows.len()));
    send(bot, chat_id, out).await?;
    Ok(())
}

async fn send(bot: &Bot, chat_id: ChatId, text: impl Into<String>) -> Result<()> {
    // Plain text — none of pTask's output needs HTML or Markdown rendering.
    bot.send_message(chat_id, text.into()).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::PtCommand;

    #[test]
    fn help_add_example_date_is_a_live_deadline() {
        // The example used a fixed 2026-10-02: once past, quick-add keeps a
        // past date as title text, so the example demonstrated nothing.
        let help = super::help_text();
        let example = help
            .split("Examples:")
            .nth(1)
            .expect("help has examples")
            .lines()
            .find_map(|l| l.trim().strip_prefix("/add "))
            .expect("help has an /add example");
        let q = ptask_core::quickadd::parse(example).unwrap();
        assert!(q.deadline.is_some(), "example {example:?} sets no deadline");
        assert_eq!(q.title, "Buy bread");
    }

    #[test]
    fn parses_commands_with_bot_suffix_and_args() {
        assert_eq!(
            PtCommand::parse_message("/add@ptask_bot Buy bread @home"),
            Some(PtCommand::Add("Buy bread @home".into()))
        );
        assert_eq!(
            PtCommand::parse_message(" /done   PT-42 "),
            Some(PtCommand::Done("PT-42".into()))
        );
        assert_eq!(
            PtCommand::parse_message("/next 5"),
            Some(PtCommand::Next("5".into()))
        );
    }

    #[test]
    fn ignores_non_commands_and_unknown_commands() {
        assert_eq!(PtCommand::parse_message("add Buy bread"), None);
        assert_eq!(PtCommand::parse_message("/unknown"), None);
    }

    #[test]
    fn redelivered_messages_do_not_duplicate_tasks_or_advance_the_next_occurrence() {
        let dir = tempfile::tempdir().unwrap();
        let db = ptask_core::Db::open(dir.path().join("bot.db")).unwrap();
        let send =
            |chat, id, verb, text| super::mutation_reply(&db, super::ChatId(chat), id, verb, text);
        let text = "Review backups every day";
        assert!(send(1, 7, "add", text).contains("PT-1"));
        assert!(send(1, 7, "add", text).contains("already applied"));
        assert!(send(2, 7, "add", text).contains("PT-2"));
        assert!(send(1, 7, "add", "different").contains("failed"));
        assert_eq!(ptask_core::tasks::list_all(&db).unwrap().len(), 2);
        let first = send(1, 8, "done", "PT-1");
        assert!(first.contains("advanced"), "{first}");
        let task = || ptask_core::tasks::resolve(&db, "PT-1").unwrap();
        let deadline = task().deadline;
        assert!(send(1, 8, "done", "PT-1").contains("already applied"));
        assert_eq!(task().deadline, deadline);
    }

    #[test]
    fn hostile_list_filter_is_a_reply_not_a_crash() {
        // CLI-7: a Telegram-sized (4096-char) nested filter overflowed the
        // handler's 2 MiB stack and aborted the bot; the unconfirmed update
        // then replayed on every restart.
        let dir = tempfile::tempdir().unwrap();
        let db = ptask_core::Db::open(dir.path().join("bot.db")).unwrap();
        let text = format!("/list {}today{}", "(".repeat(2040), ")".repeat(2040));
        let Some(PtCommand::List(filter)) = PtCommand::parse_message(&text) else {
            panic!("not a /list command");
        };
        let reply = std::thread::Builder::new()
            .stack_size(2 << 20)
            .spawn(move || super::list_reply(&db, &filter))
            .unwrap()
            .join()
            .unwrap();
        assert!(reply.starts_with("filter parse failed"), "{reply}");
    }
}

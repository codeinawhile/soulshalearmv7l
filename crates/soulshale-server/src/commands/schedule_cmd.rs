//! `soulshale schedule ...` (#716): the scheduled tasks of `[schedule]` with their next runs,
//! and their changes. `add`, `remove`, `pause` and `resume` write `soulshale.toml` (comments
//! stay) and reload it, like `soulshale config set`; `run` and `skip` change nothing on disk.

use std::fmt::Write as _;
use std::sync::Arc;

use jiff::Timestamp;
use soulshale_command::Parsed;
use soulshale_command::error::CommandError;
use soulshale_command_exec::syntax::{CommandId, ScheduleOp};
use soulshale_config::schedule::{self, Action, NewTask, Schedule, Task, When};
use soulshale_protocol::text::{Component, style};

use super::admin_cmd::{on_server, page, reply, reply_all};
use super::soulshale_cmd::{arg, err, hinted, t, value};
use super::source::CommandSource;
use crate::operator::schedule::{self as scheduler, clock};
use crate::server::Server;

const CMD: &str = "/soulshale schedule";
/// Tasks per page of the list (two lines each).
const PER_PAGE: usize = 5;
/// Examples of `<when>` for the tab completion.
const WHEN_EXAMPLES: [&str; 6] = [
    "daily 04:00",
    "mon-fri 06:00",
    "weekends 12:00",
    "every 30m",
    "every 6h",
    "cron 0 4 * * *",
];

/// Runs a `schedule` subcommand.
pub(super) fn run(
    op: ScheduleOp,
    parsed: &Parsed<CommandId>,
    source: &CommandSource,
    frame: &std::sync::Arc<crate::frame::Frame>,
) -> Result<i32, CommandError> {
    let task = parsed.args.string("task").cloned().unwrap_or_default();
    match op {
        ScheduleOp::List => {
            let page = page(parsed);
            on_server(frame, source, move |server, source| {
                reply_all(source, list(server, page));
            })
        }
        ScheduleOp::AddRestart
        | ScheduleOp::AddBackup
        | ScheduleOp::AddAnnounce
        | ScheduleOp::AddCommand => add(op, parsed, source, frame),
        ScheduleOp::Remove => on_task(frame, source, task, |server, source, task| {
            reply_all(source, remove(server, task));
        }),
        ScheduleOp::Run => on_task(frame, source, task, |server, source, task| {
            let schedule = Arc::clone(&server.config().schedule);
            let refused = match schedule.task(task).map(|t| &t.action) {
                Some(Action::Restart { .. }) => not_blocked(source, RESTART).err(),
                Some(Action::Backup) => not_blocked(source, BACKUP).err(),
                _ => None,
            };
            reply(
                source,
                refused.map_or_else(|| run_now(server, task), |e| style::error(e.message())),
            );
        }),
        ScheduleOp::Skip => on_task(frame, source, task, |server, source, task| {
            reply(source, skip(server, task));
        }),
        ScheduleOp::Pause | ScheduleOp::Resume => {
            let pausing = op == ScheduleOp::Pause;
            on_task(frame, source, task, move |server, source, task| {
                reply_all(source, pause(server, task, pausing));
            })
        }
    }
}

/// Runs `change` with the task named `task` on the server; refused for a sandboxed plugin and a
/// program when the task runs a command.
fn on_task(
    frame: &std::sync::Arc<crate::frame::Frame>,
    source: &CommandSource,
    task: String,
    change: impl FnOnce(&mut Server, &CommandSource, &str) + Send + 'static,
) -> Result<i32, CommandError> {
    on_server(frame, source, move |server, source| {
        let found = server.config().schedule.task(&task).map(|t| &t.action);
        match no_commands(source) {
            Some(why) if matches!(found, Some(Action::Command { .. })) => {
                reply(source, style::error(why));
            }
            _ => change(server, source, &task),
        }
    })
}

/// Why `source` has nothing to do with tasks that run a command, which run as the console: a
/// sandboxed plugin and a program have less rights than that.
fn no_commands(source: &CommandSource) -> Option<Component> {
    if source.sandboxed {
        return Some(t(
            "schedule.sandboxed",
            "A WebAssembly plugin cannot add, change or run tasks that run a command.",
            vec![],
        ));
    }
    matches!(source.kind, crate::commands::SourceKind::Program(_)).then(|| {
        t(
            "schedule.program",
            "A program cannot add, change or run tasks that run a command.",
            vec![],
        )
    })
}

/// The task names for the suggestions.
pub(crate) fn names(frame: &std::sync::Arc<crate::frame::Frame>) -> Vec<String> {
    frame.operator.schedule.names()
}

/// The `<when>` examples for the suggestions; quoted where the argument needs it.
pub(crate) fn when_examples(quoted: bool) -> Vec<String> {
    WHEN_EXAMPLES
        .iter()
        .map(|w| {
            if quoted {
                format!("\"{w}\"")
            } else {
                (*w).to_owned()
            }
        })
        .collect()
}

fn unknown(task: &str) -> Component {
    hinted(
        t(
            "schedule.unknown",
            "There is no scheduled task %s.",
            vec![arg(style::faulty(task))],
        ),
        t(
            "schedule.unknown.hint",
            "%s shows them.",
            vec![arg(style::run(
                Component::text(CMD),
                CMD,
                Component::text("Click to show the scheduled tasks"),
            ))],
        ),
    )
}

/// The commands the restart and backup tasks stand for.
const RESTART: &str = "soulshale restart";
const BACKUP: &str = "soulshale backup";

/// Refuses a restart or backup by a task to who may not run its command
/// (`commands.blocked`); the tasks of `soulshale.toml` run at their times.
fn not_blocked(source: &CommandSource, command: &str) -> Result<(), CommandError> {
    let systems = source.global().systems;
    if source.level >= super::BLOCKED_LEVEL
        || super::blocked_by(&systems.commands(), command, &systems.blocked).is_none()
    {
        return Ok(());
    }
    Err(CommandError::new(
        "%s",
        vec![soulshale_command::Arg::Component(Box::new(t(
            "schedule.blocked",
            "%s is blocked on this server by commands.blocked.",
            vec![value(command)],
        )))],
    ))
}

/// `When` with a line that says what is wrong.
fn parse_when(text: &str) -> Result<When, CommandError> {
    When::parse(text).map_err(|e| {
        CommandError::new(
            "%s",
            vec![soulshale_command::Arg::Component(Box::new(t(
                "schedule.when.invalid",
                "This is no time for a task: %s",
                vec![value(e)],
            )))],
        )
    })
}

/// `schedule add <name> <type> <when> [<text>]`: checked here, written on the server.
fn add(
    op: ScheduleOp,
    parsed: &Parsed<CommandId>,
    source: &CommandSource,
    frame: &std::sync::Arc<crate::frame::Frame>,
) -> Result<i32, CommandError> {
    let task = parsed.args.string("name").cloned().unwrap_or_default();
    let when = parsed.args.string("when").cloned().unwrap_or_default();
    let text = parsed.args.string("text").cloned().unwrap_or_default();
    if !schedule::valid_name(&task) {
        return Err(err(
            "schedule.name.invalid",
            "A task name has 1 to 32 letters, digits, - or _.",
        ));
    }
    parse_when(&when)?;
    match op {
        ScheduleOp::AddRestart => not_blocked(source, RESTART)?,
        ScheduleOp::AddBackup => not_blocked(source, BACKUP)?,
        ScheduleOp::AddCommand => {
            if let Some(why) = no_commands(source) {
                return Err(CommandError::new(
                    "%s",
                    vec![soulshale_command::Arg::Component(Box::new(why))],
                ));
            }
        }
        _ => {}
    }
    let (kind, text_key) = match op {
        ScheduleOp::AddRestart => ("restart", None),
        ScheduleOp::AddBackup => ("backup", None),
        ScheduleOp::AddAnnounce => ("announce", Some("text")),
        _ => ("command", Some("command")),
    };
    on_server(frame, source, move |server, source| {
        if server.config().schedule.task(&task).is_some() {
            reply(
                source,
                style::error(t(
                    "schedule.exists",
                    "A task %s exists already.",
                    vec![arg(style::faulty(&task))],
                )),
            );
            return;
        }
        let new = NewTask {
            name: &task,
            kind,
            when: when.trim(),
            text: text_key.map(|key| (key, text.as_str())),
        };
        let edited = super::config_cmd::edit_file(server, |file| {
            schedule::add_task_in_text(file, &new).map(Some)
        });
        let mut lines = written(edited);
        if lines.is_empty() {
            log::info!("{} scheduled the task {task}", source.text_name());
            lines.push(style::text(t(
                "schedule.added",
                "Scheduled %s.",
                vec![value(&task)],
            )));
            lines.extend(next_line(server, &task));
        }
        reply_all(source, lines);
    })
}

/// The lines of a failed change of the file; none when it was written and reloaded.
fn written(
    edited: Result<Option<Result<crate::server::ReloadReport, String>>, Vec<Component>>,
) -> Vec<Component> {
    match edited {
        Err(lines) => lines,
        Ok(Some(Err(e))) => vec![style::error(t(
            "schedule.reload_failed",
            "The task is written, but the configuration was not reloaded: %s",
            vec![value(e)],
        ))],
        Ok(_) => Vec::new(),
    }
}

/// `Next run: Sun 04:00, in 4h 20m` of the task `name`.
fn next_line(server: &Server, task: &str) -> Option<Component> {
    let schedule = Arc::clone(&server.config().schedule);
    let (views, tz) = server
        .frame()
        .operator
        .schedule
        .view(&schedule, server.frame().operator.dir());
    let view = views.into_iter().find(|v| v.name == task)?;
    Some(style::text(t(
        "schedule.next",
        "Next run: %s",
        vec![arg(next_text(view.next, &tz, Timestamp::now()))],
    )))
}

fn next_text(next: Option<Timestamp>, tz: &jiff::tz::TimeZone, now: Timestamp) -> Component {
    match next {
        Some(at) => style::hover(
            style::value(format!(
                "{}, {}",
                clock::short_text(at, tz, now),
                t_in(at, now)
            )),
            Component::text(clock::full_text(at, tz)),
        ),
        None => style::measured("never", true),
    }
}

fn t_in(at: Timestamp, now: Timestamp) -> String {
    format!("in {}", clock::until_text(at, now))
}

/// `schedule [list [<page>]]`.
fn list(server: &Server, page_no: usize) -> Vec<Component> {
    let schedule = Arc::clone(&server.config().schedule);
    if schedule.tasks.is_empty() {
        return vec![
            style::text(t("schedule.empty", "No tasks are scheduled.", vec![])),
            style::field(
                t("schedule.empty.hint", "Add one", vec![]),
                style::usage(
                    &format!("{CMD} add"),
                    "<name> restart|backup|announce|command <when>",
                ),
            ),
        ];
    }
    let (views, tz) = server
        .frame()
        .operator
        .schedule
        .view(&schedule, server.frame().operator.dir());
    let now = Timestamp::now();
    let (entries, page_no, pages) = style::page(&views, page_no, PER_PAGE);
    let mut lines = vec![
        style::title_page(
            t("schedule.title", "Scheduled tasks", vec![]),
            page_no,
            pages,
        ),
        style::field(
            t("schedule.zone", "Time zone", vec![]),
            style::value(format!(
                "{}, now {}",
                clock::zone_name(&tz),
                clock::short_text(now, &tz, now)
            )),
        ),
    ];
    let countdown = server
        .frame()
        .operator
        .restart
        .plan()
        .and_then(|plan| plan.task);
    for view in entries {
        let Some(task) = schedule.task(&view.name) else {
            continue;
        };
        lines.push(task_line(task));
        let mut state = if task.paused {
            vec![style::value("paused")]
        } else if countdown.as_deref() == Some(task.name.as_str()) {
            vec![style::value("restart countdown running")]
        } else if view.skip {
            vec![
                style::value("next run skipped"),
                Component::empty()
                    .append(style::colored("then ", style::TEXT))
                    .append(next_text(view.next, &tz, now)),
            ]
        } else {
            vec![next_text(view.next, &tz, now)]
        };
        state.extend(clicks(task));
        lines.push(style::joined(state));
    }
    lines.extend(style::pager(&format!("{CMD} list"), page_no, pages));
    lines
}

/// `name · type · when`, the details on hover.
fn task_line(task: &Task) -> Component {
    let mut details = format!("Type: {}\nWhen: {}", task.action.kind(), task.when_text);
    match &task.action {
        Action::Restart { reason } if !reason.is_empty() => {
            let _ = write!(details, "\nReason: {reason}");
        }
        Action::Announce { text, action_bar } => {
            let _ = write!(details, "\nText: {text}");
            if *action_bar {
                details.push_str("\nAbove the hotbar");
            }
        }
        Action::Command { command } => {
            let _ = write!(details, "\nCommand: /{command}");
        }
        _ => {}
    }
    if task.catch_up {
        details.push_str("\nCatches up on missed runs");
    }
    if task.wake {
        details.push_str("\nWakes a sleeping server");
    }
    style::hover(
        style::joined([
            style::value(task.name.clone()),
            style::text(Component::text(task.action.kind())),
            style::value(task.when_text.clone()),
        ]),
        Component::text(details),
    )
}

/// What can be done with a task; each click fills in its command.
fn clicks(task: &Task) -> [Component; 4] {
    let click = |action: &str, what: &str| {
        style::fill(
            Component::text(action),
            &format!("{CMD} {action} {}", task.name),
            Component::text(format!("{what}\nClick to put it into the chat field")),
        )
    };
    [
        click("run", "Runs it now"),
        click("skip", "Skips its next run, or no longer skips it"),
        if task.paused {
            click("resume", "Runs it again at its times")
        } else {
            click("pause", "Does not run it until resumed")
        },
        click("remove", "Removes it"),
    ]
}

/// `schedule remove <task>`.
fn remove(server: &mut Server, task: &str) -> Vec<Component> {
    if server.config().schedule.task(task).is_none() {
        return vec![unknown(task)];
    }
    let cancelled = scheduler::cancel_countdown(server, task);
    let edited =
        super::config_cmd::edit_file(server, |file| schedule::remove_task_in_text(file, task));
    let mut lines = written(edited);
    if lines.is_empty() {
        log::info!("Removed the scheduled task {task}");
        lines.push(style::text(t(
            "schedule.removed",
            "Removed the task %s.",
            vec![value(task)],
        )));
        if cancelled {
            lines.push(style::text(t(
                "schedule.countdown_cancelled",
                "Its restart countdown was cancelled.",
                vec![],
            )));
        }
    }
    lines
}

/// `schedule pause|resume <task>`.
fn pause(server: &mut Server, task: &str, paused: bool) -> Vec<Component> {
    let Some(current) = server.config().schedule.task(task).map(|t| t.paused) else {
        return vec![unknown(task)];
    };
    if current == paused {
        return vec![style::text(if paused {
            t(
                "schedule.paused.already",
                "%s is paused already.",
                vec![value(task)],
            )
        } else {
            t(
                "schedule.resumed.already",
                "%s is not paused.",
                vec![value(task)],
            )
        })];
    }
    let cancelled = paused && scheduler::cancel_countdown(server, task);
    let edited = super::config_cmd::edit_file(server, |file| {
        schedule::set_paused_in_text(file, task, paused)
    });
    let mut lines = written(edited);
    if lines.is_empty() {
        log::info!(
            "{} the scheduled task {task}",
            if paused { "Paused" } else { "Resumed" }
        );
        if paused {
            lines.push(style::text(t(
                "schedule.paused",
                "Paused %s, it does not run until resumed.",
                vec![value(task)],
            )));
        } else {
            lines.push(style::text(t(
                "schedule.resumed",
                "Resumed %s.",
                vec![value(task)],
            )));
            lines.extend(next_line(server, task));
        }
        if cancelled {
            lines.push(style::text(t(
                "schedule.countdown_cancelled",
                "Its restart countdown was cancelled.",
                vec![],
            )));
        }
    }
    lines
}

/// `schedule run <task>`: now; its times stay.
fn run_now(server: &mut Server, task: &str) -> Component {
    let schedule: Arc<Schedule> = Arc::clone(&server.config().schedule);
    let Some(found) = schedule.task(task) else {
        return unknown(task);
    };
    match scheduler::run(server, &schedule, found, None) {
        Ok(()) => style::text(match found.action {
            Action::Restart { .. } => t(
                "schedule.ran.restart",
                "Started the restart countdown of %s: %s",
                vec![
                    value(task),
                    value(crate::operator::restart::duration_text(u64::from(
                        schedule.countdown_of(found).first().copied().unwrap_or(0),
                    ))),
                ],
            ),
            Action::Backup => t(
                "schedule.ran.backup",
                "Started the backup of %s, %s shows it.",
                vec![
                    value(task),
                    arg(style::run(
                        Component::text("/soulshale backup status"),
                        "/soulshale backup status",
                        Component::text("Click to show it"),
                    )),
                ],
            ),
            _ => t("schedule.ran", "Ran %s.", vec![value(task)]),
        }),
        Err(e) => style::error(t(
            "schedule.run_failed",
            "%s did not run: %s",
            vec![value(task), value(e)],
        )),
    }
}

/// `schedule skip <task>`: its running restart countdown is cancelled, else its next run is
/// skipped (or no longer).
fn skip(server: &mut Server, task: &str) -> Component {
    if server.config().schedule.task(task).is_none() {
        return unknown(task);
    }
    if scheduler::cancel_countdown(server, task) {
        log::info!("Skipped the running restart of the scheduled task {task}");
        return style::text(t(
            "schedule.skipped.countdown",
            "Cancelled the running restart countdown of %s.",
            vec![value(task)],
        ));
    }
    let schedule = Arc::clone(&server.config().schedule);
    let operator = &server.frame().operator;
    match operator
        .schedule
        .toggle_skip(&schedule, operator.dir(), task)
    {
        Some(true) => {
            log::info!("The next run of the scheduled task {task} is skipped");
            style::text(t(
                "schedule.skipped",
                "The next run of %s is skipped.",
                vec![value(task)],
            ))
        }
        Some(false) => style::text(t(
            "schedule.unskipped",
            "The next run of %s is no longer skipped.",
            vec![value(task)],
        )),
        None => unknown(task),
    }
}

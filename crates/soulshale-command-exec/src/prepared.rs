//! Function lines prepared once on load and `/reload`: score commands, `execute if score`
//! tests and `execute store ... score` with plain holder names read their names, numbers and
//! operation from the parse result here (the store callback is made here once), so a run goes
//! straight to the scoreboard without the argument lookups, holder lists and objective checks
//! of the general path.
//!
//! A prepared step only covers the common case: a silent source, holders that are plain names
//! (no selector, no `*`, no entity or online player of that name), existing objectives and no
//! `displayAutoUpdate`. Everything else returns `None` before any change, and the line runs
//! the general path ([`crate::scores::run`], [`crate::execute::test`],
//! [`crate::execute::modify`]) instead, which does the
//! same in the same order.

use soulshale_command::bounds::IntRange;
use soulshale_command::error::CommandError;
use soulshale_command::game_values::{GameValue, ScoreHolderArg, ScoreOperation};
use soulshale_command::parse::{Args, Parsed};

use crate::Env;
use crate::engine::Callback;
use crate::source::CommandSource;
use crate::syntax::{CommandId, CompareOp, ExecuteCondition, ExecuteOp, ScoreboardOp, StoreTarget};

/// The prepared parts of a line; `None` from [`Prepared::of`] when nothing could be prepared.
#[derive(Debug)]
pub struct Prepared {
    /// The command.
    command: Option<ScoreCommand>,
    /// The `execute if|unless score` tests and `execute store ... score` by stage.
    stages: Box<[Option<StageStep>]>,
}

#[derive(Debug)]
enum StageStep {
    Test(ScoreTest),
    /// `execute store result|success score <name> <objective>`.
    Store {
        holder: Box<str>,
        objective: Box<str>,
        callback: Callback,
    },
}

#[derive(Debug)]
enum ScoreCommand {
    /// `scoreboard players set|add|remove <name> <objective> <score>`.
    Change {
        op: ScoreboardOp,
        holder: Box<str>,
        objective: Box<str>,
        amount: i32,
    },
    /// `scoreboard players operation <name> <objective> <op> <name> <objective>` (not `><`).
    Operation {
        target: Box<str>,
        target_objective: Box<str>,
        op: ScoreOperation,
        source: Box<str>,
        source_objective: Box<str>,
    },
    /// `scoreboard players get <name> <objective>`.
    Get {
        holder: Box<str>,
        objective: Box<str>,
    },
}

#[derive(Debug)]
struct ScoreTest {
    holder: Box<str>,
    objective: Box<str>,
    check: Check,
}

#[derive(Debug)]
enum Check {
    Matches(IntRange),
    Compare {
        op: CompareOp,
        holder: Box<str>,
        objective: Box<str>,
    },
}

impl Prepared {
    /// The prepared steps of a parsed line, if any.
    pub fn of(parsed: &Parsed<CommandId>) -> Option<Prepared> {
        let command = command(parsed.command, &parsed.args);
        let stages: Box<[Option<StageStep>]> = parsed
            .stages
            .iter()
            .map(|st| match st.modifier {
                Some(CommandId::Execute(ExecuteOp::Test { condition, .. })) => {
                    test(condition, &st.args).map(StageStep::Test)
                }
                Some(CommandId::Execute(ExecuteOp::Store {
                    target: StoreTarget::Score,
                    result,
                })) => {
                    let holder = name(&st.args, "targets")?;
                    let objective = st.args.string("objective")?;
                    Some(StageStep::Store {
                        holder: holder.into(),
                        objective: objective.as_str().into(),
                        callback: crate::execute::score_store(holder, objective, result),
                    })
                }
                _ => None,
            })
            .collect();
        (command.is_some() || stages.iter().any(Option::is_some))
            .then_some(Prepared { command, stages })
    }

    /// Runs the command if its prepared step covers this run.
    pub fn run(&self, source: &CommandSource, env: &Env<'_>) -> Option<Result<i32, CommandError>> {
        let command = self.command.as_ref()?;
        if !source.silent {
            return None;
        }
        match command {
            ScoreCommand::Change {
                op,
                holder,
                objective,
                amount,
            } => {
                plain(holder, source, env)?;
                let mut board = env.global.systems.game.scoreboard();
                let o = board.objective(objective)?;
                if o.criteria.is_read_only() || o.display_auto_update {
                    return None;
                }
                let before = board.score(holder, objective).map_or(0, |s| s.value);
                let value = match op {
                    ScoreboardOp::Set => *amount,
                    ScoreboardOp::Add => before.wrapping_add(*amount),
                    _ => before.wrapping_sub(*amount),
                };
                board.set_score(holder, objective, value, None);
                Some(Ok(value))
            }
            ScoreCommand::Operation {
                target,
                target_objective,
                op,
                source: from,
                source_objective,
            } => {
                plain(target, source, env)?;
                plain(from, source, env)?;
                let mut board = env.global.systems.game.scoreboard();
                let o = board.objective(target_objective)?;
                if o.criteria.is_read_only() || o.display_auto_update {
                    return None;
                }
                board.objective(source_objective)?;
                let a = board.touch_value(target, target_objective).unwrap_or(0);
                let b = board.touch_value(from, source_objective).unwrap_or(0);
                Some(crate::scores::operate(*op, a, b).map(|(a, _)| {
                    board.set_score(target, target_objective, a, None);
                    a
                }))
            }
            ScoreCommand::Get { holder, objective } => {
                plain(holder, source, env)?;
                let board = env.global.systems.game.scoreboard();
                board.objective(objective)?;
                board.score(holder, objective).map(|s| Ok(s.value))
            }
        }
    }

    /// Tests the condition of the stage if its prepared step covers this run (the count of
    /// [`crate::execute::test`]).
    pub fn test(
        &self,
        stage: usize,
        source: &CommandSource,
        env: &Env<'_>,
    ) -> Option<Result<i32, CommandError>> {
        let Some(StageStep::Test(test)) = self.stages.get(stage)? else {
            return None;
        };
        plain(&test.holder, source, env)?;
        if let Check::Compare { holder, .. } = &test.check {
            plain(holder, source, env)?;
        }
        let board = env.global.systems.game.scoreboard();
        board.objective(&test.objective)?;
        let value = board.score(&test.holder, &test.objective).map(|s| s.value);
        let passes = match &test.check {
            Check::Matches(range) => value.is_some_and(|v| range.matches(v)),
            Check::Compare {
                op,
                holder,
                objective,
            } => {
                board.objective(objective)?;
                let other = board.score(holder, objective).map(|s| s.value);
                match (value, other) {
                    (Some(a), Some(b)) => match op {
                        CompareOp::Eq => a == b,
                        CompareOp::Lt => a < b,
                        CompareOp::Le => a <= b,
                        CompareOp::Gt => a > b,
                        CompareOp::Ge => a >= b,
                    },
                    _ => false,
                }
            }
        };
        Some(Ok(i32::from(passes)))
    }

    /// The source of `execute store ... score` of the stage if its prepared step covers this
    /// run (the source of [`crate::execute::modify`]).
    pub fn store(
        &self,
        stage: usize,
        source: &CommandSource,
        env: &Env<'_>,
    ) -> Option<CommandSource> {
        let Some(StageStep::Store {
            holder,
            objective,
            callback,
        }) = self.stages.get(stage)?
        else {
            return None;
        };
        plain(holder, source, env)?;
        env.global.systems.game.scoreboard().objective(objective)?;
        Some(source.with_callback(Callback::chain(&source.callback, callback)))
    }
}

/// `Some` when the name stands for itself: no entity of that UUID, no online player of that
/// name ([`crate::scores::named`]).
fn plain(name: &str, source: &CommandSource, env: &Env<'_>) -> Option<()> {
    crate::scores::named(env, source, name)
        .is_none()
        .then_some(())
}

fn name<'a>(args: &'a Args, arg: &str) -> Option<&'a str> {
    match args.game(arg)? {
        GameValue::ScoreHolder(ScoreHolderArg::Name(name)) => Some(name),
        _ => None,
    }
}

fn boxed(args: &Args, arg: &str) -> Option<Box<str>> {
    args.string(arg).map(|s| s.as_str().into())
}

fn command(command: CommandId, args: &Args) -> Option<ScoreCommand> {
    let CommandId::Scoreboard(op) = command else {
        return None;
    };
    match op {
        ScoreboardOp::Set | ScoreboardOp::Add | ScoreboardOp::Remove => {
            Some(ScoreCommand::Change {
                op,
                holder: name(args, "targets")?.into(),
                objective: boxed(args, "objective")?,
                amount: *args.int("score")?,
            })
        }
        ScoreboardOp::Operation => {
            let Some(GameValue::Operation(op)) = args.game("operation") else {
                return None;
            };
            if *op == ScoreOperation::Swap {
                return None;
            }
            Some(ScoreCommand::Operation {
                target: name(args, "targets")?.into(),
                target_objective: boxed(args, "targetObjective")?,
                op: *op,
                source: name(args, "source")?.into(),
                source_objective: boxed(args, "sourceObjective")?,
            })
        }
        ScoreboardOp::Get => Some(ScoreCommand::Get {
            holder: name(args, "target")?.into(),
            objective: boxed(args, "objective")?,
        }),
        _ => None,
    }
}

fn test(condition: ExecuteCondition, args: &Args) -> Option<ScoreTest> {
    let check = match condition {
        ExecuteCondition::ScoreMatches => Check::Matches(*args.int_range("range")?),
        ExecuteCondition::Score(op) => Check::Compare {
            op,
            holder: name(args, "source")?.into(),
            objective: boxed(args, "sourceObjective")?,
        },
        _ => return None,
    };
    Some(ScoreTest {
        holder: name(args, "target")?.into(),
        objective: boxed(args, "targetObjective")?,
        check,
    })
}

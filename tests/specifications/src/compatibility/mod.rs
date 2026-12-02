//! Differential compatibility: fsh judged against reference shells.
//!
//! Compatibility is measured, not discovered. A case is a script plus the
//! engines it runs in and an [`Oracle`]; the oracle's result is the
//! expectation, and every engine must reproduce it. The reference shells and
//! the `argvdump`/`emit` instruments are artifacts the runner resolves and
//! passes in, exactly like the shell under test: nothing is looked up on the
//! developer's `PATH` and nothing is skipped when it is missing.
//!
//! Each case is its own test, declared with [`crate::compatibility_cases!`], so
//! nextest schedules, isolates and reports cases individually.
//!
//! Verdicts are strict in both directions. A mismatch without a
//! [`KnownFailure`] fails; a marked engine that starts passing fails too, until
//! the marker is removed. Routing is judged separately from output: in auto
//! mode a case may require the engine that must run it, so the right bytes
//! produced by the wrong engine still fail.

mod case;
mod sandbox;
mod verdict;

pub use case::{Case, Engine, KnownFailure, Oracle, Stderr};
pub use verdict::Failure;

use sandbox::{Artifacts, Observation, Sandbox, Termination};
use verdict::{EngineResult, Expectation, Trace};

/// Declare compatibility cases, one test each:
///
/// ```ignore
/// compatibility_cases! {
///     /// Quoting suppresses pathname expansion.
///     single_quoted_glob_is_literal: Case::posix_only("argvdump '*.rs'");
/// }
/// ```
#[macro_export]
macro_rules! compatibility_cases {
    ($($(#[$attribute:meta])* $name:ident: $case:expr;)*) => {
        $(
            $(#[$attribute])*
            #[test]
            fn $name() -> Result<(), $crate::compatibility::Failure> {
                $crate::compatibility::verify(
                    concat!(module_path!(), "::", stringify!($name)),
                    $case,
                )
            }
        )*
    };
}

/// Run `case` in every engine it names and judge the results.
pub fn verify(name: &str, case: Case) -> Result<(), Failure> {
    if let Some(reason) = case.misdeclared {
        return Err(Failure::misdeclared(name, reason));
    }
    let artifacts =
        Artifacts::from_runner().map_err(|error| Failure::infrastructure(name, error))?;
    let sandbox =
        Sandbox::new(&case, &artifacts).map_err(|error| Failure::infrastructure(name, error))?;
    let result = judge(name, &case, &artifacts, &sandbox);
    sandbox
        .close()
        .map_err(|error| Failure::infrastructure(name, error))?;
    result
}

fn judge(name: &str, case: &Case, artifacts: &Artifacts, sandbox: &Sandbox) -> Result<(), Failure> {
    let infrastructure = |error| Failure::infrastructure(name, error);
    let expectation = expectation(case, artifacts, sandbox)
        .map_err(infrastructure)?
        .map_err(|disagreement| Failure::disagreement(name, case, disagreement))?;
    let mut results = Vec::new();
    for engine in case.engines {
        let mut args: Vec<&str> = engine.flags().to_vec();
        // Stable diagnostics: no colour, no "did you mean" lookups.
        args.extend(["--no-color", "--no-dym", "-c", case.script]);
        let observation = sandbox
            .invoke(&artifacts.fsh, &args, case.files)
            .map_err(infrastructure)?;
        let trace = sandbox
            .read_engine_trace()
            .map_err(infrastructure)?
            .as_deref()
            .and_then(Trace::parse);
        results.push(EngineResult::judge(
            case,
            *engine,
            &expectation,
            observation,
            trace,
        ));
    }
    verdict::conclude(name, case, &expectation, &results)
}

/// The expectation, or the references' disagreement when they cannot agree.
fn expectation(
    case: &Case,
    artifacts: &Artifacts,
    sandbox: &Sandbox,
) -> std::io::Result<Result<Expectation, Vec<(&'static str, Observation)>>> {
    let references: Vec<(&'static str, &std::path::Path, &[&str])> = match case.oracle {
        Oracle::Expect {
            stdout,
            exit,
            diagnostic,
        } => {
            let home = sandbox.home();
            return Ok(Ok(Expectation::literal(
                stdout.replace("{HOME}", &home.to_string_lossy()),
                exit,
                diagnostic,
            )));
        }
        Oracle::Posix => vec![
            ("bash --posix", &artifacts.bash, BASH_POSIX),
            ("dash", &artifacts.dash, &[]),
        ],
        Oracle::BashPosix => vec![("bash --posix", &artifacts.bash, BASH_POSIX)],
        Oracle::Bash => vec![("bash", &artifacts.bash, BASH)],
    };
    let mut observed = Vec::new();
    for (label, program, prefix) in references {
        let mut args = prefix.to_vec();
        args.extend(["-c", case.script]);
        observed.push((label, sandbox.invoke(program, &args, case.files)?));
    }
    // A reference that ran out of time says nothing about the right answer, so
    // it can neither become the expectation (which would let fsh hang and pass)
    // nor read as a disagreement.
    if let Some((label, _)) = observed
        .iter()
        .find(|(_, observation)| observation.termination == Termination::TimedOut)
    {
        return Err(std::io::Error::other(format!(
            "{label} did not finish before the deadline, so the case has no expectation"
        )));
    }
    Ok(Expectation::agreed(case.stderr, observed))
}

/// Reference bash never sources startup files; `BASH_ENV` is unset anyway.
const BASH: &[&str] = &["--noprofile", "--norc"];
const BASH_POSIX: &[&str] = &["--noprofile", "--norc", "--posix"];

// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! POSIX `test` and `[`.
//!
//! The operands are evaluated from their count: the one- and two-operand forms
//! directly, the longer ones through brush's parser, and every form through the
//! primaries below.

use brush_parser::ast as brush_ast;

/// Evaluate a POSIX test(1) expression (brush's TestExpr) against Env.
pub fn eval_test_expr(
    expr: &brush_ast::TestExpr,
    env: &fshell_engine::Env,
) -> Result<bool, String> {
    match expr {
        brush_ast::TestExpr::False => Ok(false),
        brush_ast::TestExpr::Literal(s) => Ok(!s.is_empty()),
        brush_ast::TestExpr::And(a, b) => Ok(eval_test_expr(a, env)? && eval_test_expr(b, env)?),
        brush_ast::TestExpr::Or(a, b) => Ok(eval_test_expr(a, env)? || eval_test_expr(b, env)?),
        brush_ast::TestExpr::Not(inner) => Ok(!eval_test_expr(inner, env)?),
        brush_ast::TestExpr::Parenthesized(inner) => eval_test_expr(inner, env),
        brush_ast::TestExpr::UnaryTest(op, val) => Ok(eval_unary_test(op, val, env)),
        brush_ast::TestExpr::BinaryTest(op, left, right) => eval_binary_test(op, left, right, env),
    }
}

fn eval_unary_test(op: &brush_ast::UnaryPredicate, val: &str, env: &fshell_engine::Env) -> bool {
    let path = || env.resolve_path(val);
    match op {
        brush_ast::UnaryPredicate::StringHasNonZeroLength => !val.is_empty(),
        brush_ast::UnaryPredicate::StringHasZeroLength => val.is_empty(),
        brush_ast::UnaryPredicate::FileExists => path().exists(),
        brush_ast::UnaryPredicate::FileExistsAndIsRegularFile => path().is_file(),
        brush_ast::UnaryPredicate::FileExistsAndIsDir => path().is_dir(),
        brush_ast::UnaryPredicate::FileExistsAndIsReadable => std::fs::metadata(path())
            .map(|m| !m.permissions().readonly())
            .unwrap_or(false),
        brush_ast::UnaryPredicate::FileExistsAndIsWritable => {
            std::fs::metadata(path())
                .map(|m| !m.permissions().readonly())
                .unwrap_or(false)
                || !path().exists()
        }
        brush_ast::UnaryPredicate::FileExistsAndIsExecutable => {
            #[cfg(unix)]
            {
                std::fs::metadata(path())
                    .map(|m| {
                        use std::os::unix::fs::PermissionsExt;
                        m.permissions().mode() & 0o111 != 0
                    })
                    .unwrap_or(false)
            }
            #[cfg(not(unix))]
            {
                false
            }
        }
        brush_ast::UnaryPredicate::FileExistsAndIsNotZeroLength => std::fs::metadata(path())
            .map(|m| m.len() > 0)
            .unwrap_or(false),
        brush_ast::UnaryPredicate::FileExistsAndIsSymlink => path().is_symlink(),
        _ => false,
    }
}

fn eval_binary_test(
    op: &brush_ast::BinaryPredicate,
    left: &str,
    right: &str,
    env: &fshell_engine::Env,
) -> Result<bool, String> {
    match op {
        brush_ast::BinaryPredicate::StringExactlyMatchesString
        | brush_ast::BinaryPredicate::StringExactlyMatchesPattern => Ok(left == right),
        brush_ast::BinaryPredicate::StringDoesNotExactlyMatchString
        | brush_ast::BinaryPredicate::StringDoesNotExactlyMatchPattern => Ok(left != right),
        brush_ast::BinaryPredicate::LeftSortsBeforeRight => Ok(left < right),
        brush_ast::BinaryPredicate::LeftSortsAfterRight => Ok(left > right),
        brush_ast::BinaryPredicate::StringMatchesRegex
        | brush_ast::BinaryPredicate::StringContainsSubstring => {
            // Simplify: contains check
            Ok(left.contains(right))
        }
        brush_ast::BinaryPredicate::ArithmeticEqualTo => Ok(parse_int(left)? == parse_int(right)?),
        brush_ast::BinaryPredicate::ArithmeticNotEqualTo => {
            Ok(parse_int(left)? != parse_int(right)?)
        }
        brush_ast::BinaryPredicate::ArithmeticLessThan => Ok(parse_int(left)? < parse_int(right)?),
        brush_ast::BinaryPredicate::ArithmeticLessThanOrEqualTo => {
            Ok(parse_int(left)? <= parse_int(right)?)
        }
        brush_ast::BinaryPredicate::ArithmeticGreaterThan => {
            Ok(parse_int(left)? > parse_int(right)?)
        }
        brush_ast::BinaryPredicate::ArithmeticGreaterThanOrEqualTo => {
            Ok(parse_int(left)? >= parse_int(right)?)
        }
        brush_ast::BinaryPredicate::LeftFileIsNewerOrExistsWhenRightDoesNot => Ok(
            eval_file_binary("-nt", &env.resolve_path(left), &env.resolve_path(right)),
        ),
        brush_ast::BinaryPredicate::LeftFileIsOlderOrDoesNotExistWhenRightDoes => Ok(
            eval_file_binary("-ot", &env.resolve_path(left), &env.resolve_path(right)),
        ),
        brush_ast::BinaryPredicate::FilesReferToSameDeviceAndInodeNumbers => Ok(eval_file_binary(
            "-ef",
            &env.resolve_path(left),
            &env.resolve_path(right),
        )),
    }
}

fn parse_int(s: &str) -> Result<i64, String> {
    s.trim()
        .parse::<i64>()
        .map_err(|_| format!("{}: integer expression expected", s.trim()))
}

pub(crate) fn eval_file_binary(op: &str, left: &std::path::Path, right: &std::path::Path) -> bool {
    let left_metadata = std::fs::metadata(left).ok();
    let right_metadata = std::fs::metadata(right).ok();

    match op {
        "-nt" => match (left_metadata.as_ref(), right_metadata.as_ref()) {
            (Some(left), Some(right)) => match (left.modified(), right.modified()) {
                (Ok(left), Ok(right)) => left > right,
                _ => false,
            },
            (Some(_), None) => true,
            _ => false,
        },
        "-ot" => match (left_metadata.as_ref(), right_metadata.as_ref()) {
            (Some(left), Some(right)) => match (left.modified(), right.modified()) {
                (Ok(left), Ok(right)) => left < right,
                _ => false,
            },
            (None, Some(_)) => true,
            _ => false,
        },
        "-ef" => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;

                match (left_metadata.as_ref(), right_metadata.as_ref()) {
                    (Some(left), Some(right)) => {
                        left.dev() == right.dev() && left.ino() == right.ino()
                    }
                    _ => false,
                }
            }
            #[cfg(not(unix))]
            {
                false
            }
        }
        _ => false,
    }
}

/// Evaluate the operands of `test`/`[` from their count, as POSIX test(1)
/// specifies: one operand is a string, two are a unary primary and its
/// operand, and the longer forms build on those. A two-operand expression
/// whose first word is no unary operator is a usage error, not a false test.
pub fn eval_test_args(args: &[String], env: &fshell_engine::Env) -> Result<bool, String> {
    let clean_args: &[String] = if let Some(last) = args.last()
        && last == "]"
    {
        &args[..args.len() - 1]
    } else {
        args
    };

    match clean_args.len() {
        0 => Ok(false),
        1 => Ok(!clean_args[0].is_empty()),
        2 => {
            if clean_args[0] == "!" {
                Ok(clean_args[1].is_empty())
            } else {
                eval_unary_primary(&clean_args[0], &clean_args[1], env)
            }
        }
        3 => {
            if is_binary_primary(&clean_args[1]) {
                eval_binary_primary(&clean_args[0], &clean_args[1], &clean_args[2], env)
            } else if clean_args[0] == "!" {
                Ok(!eval_test_args(&clean_args[1..], env)?)
            } else if clean_args[0] == "(" && clean_args[2] == ")" {
                Ok(!clean_args[1].is_empty())
            } else {
                Ok(false)
            }
        }
        4 => {
            if clean_args[0] == "!" {
                Ok(!eval_test_args(&clean_args[1..], env)?)
            } else if clean_args[0] == "(" && clean_args[3] == ")" {
                eval_test_args(&clean_args[1..3], env)
            } else {
                match brush_parser::test_command::parse(clean_args) {
                    Ok(expr) => eval_test_expr(&expr, env),
                    Err(error) => Err(format!("invalid test expression: {error}")),
                }
            }
        }
        _ => match brush_parser::test_command::parse(clean_args) {
            Ok(expr) => eval_test_expr(&expr, env),
            Err(error) => Err(format!("invalid test expression: {error}")),
        },
    }
}

fn is_binary_primary(op: &str) -> bool {
    matches!(
        op,
        "=" | "=="
            | "!="
            | "<"
            | ">"
            | "-eq"
            | "-ne"
            | "-lt"
            | "-le"
            | "-gt"
            | "-ge"
            | "-nt"
            | "-ot"
            | "-ef"
    )
}

pub(crate) fn path_access(path: &std::path::Path, mode: libc::c_int) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let c_path = match std::ffi::CString::new(path.as_os_str().as_bytes()) {
        Ok(p) => p,
        Err(_) => return false,
    };
    // SAFETY: c_path is a valid null-terminated string; access only queries permissions.
    unsafe { libc::access(c_path.as_ptr(), mode) == 0 }
}

#[cfg(unix)]
#[allow(clippy::unnecessary_cast)]
pub(crate) fn file_type_is(path: &std::path::Path, kind: libc::mode_t) -> bool {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(path)
        .map(|metadata| metadata.mode() & libc::S_IFMT as u32 == kind as u32)
        .unwrap_or(false)
}

#[cfg(unix)]
#[allow(clippy::unnecessary_cast)]
pub(crate) fn mode_is(path: &std::path::Path, bit: libc::mode_t) -> bool {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(path)
        .map(|metadata| metadata.mode() & bit as u32 != 0)
        .unwrap_or(false)
}

/// Evaluate unary primary `op` on `val`; an operator test(1) does not define
/// is a usage error.
fn eval_unary_primary(op: &str, val: &str, env: &fshell_engine::Env) -> Result<bool, String> {
    let path = || env.resolve_path(val);
    Ok(match op {
        "-n" => !val.is_empty(),
        "-z" => val.is_empty(),
        "-e" | "-a" => path().exists(),
        "-f" => path().is_file(),
        "-d" => path().is_dir(),
        "-b" => file_type_is(&path(), libc::S_IFBLK),
        "-c" => file_type_is(&path(), libc::S_IFCHR),
        "-p" => file_type_is(&path(), libc::S_IFIFO),
        "-S" => file_type_is(&path(), libc::S_IFSOCK),
        "-g" => mode_is(&path(), libc::S_ISGID),
        "-u" => mode_is(&path(), libc::S_ISUID),
        "-k" => mode_is(&path(), libc::S_ISVTX),
        "-r" => path_access(&path(), libc::R_OK),
        "-w" => path_access(&path(), libc::W_OK),
        "-x" => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::metadata(path())
                    .map(|m| m.permissions().mode() & 0o111 != 0)
                    .unwrap_or(false)
            }
            #[cfg(not(unix))]
            {
                false
            }
        }
        "-s" => std::fs::metadata(path())
            .map(|m| m.len() > 0)
            .unwrap_or(false),
        "-h" | "-L" => path().is_symlink(),
        "-t" => val
            .parse::<i32>()
            .is_ok_and(|fd| unsafe { libc::isatty(fd) == 1 }),
        "-O" => {
            use std::os::unix::fs::MetadataExt;
            std::fs::metadata(path())
                .is_ok_and(|metadata| metadata.uid() == unsafe { libc::geteuid() })
        }
        "-G" => {
            use std::os::unix::fs::MetadataExt;
            std::fs::metadata(path())
                .is_ok_and(|metadata| metadata.gid() == unsafe { libc::getegid() })
        }
        _ => return Err(format!("{op}: unary operator expected")),
    })
}

fn eval_binary_primary(
    left: &str,
    op: &str,
    right: &str,
    env: &fshell_engine::Env,
) -> Result<bool, String> {
    match op {
        "=" | "==" => Ok(left == right),
        "!=" => Ok(left != right),
        "<" => Ok(left < right),
        ">" => Ok(left > right),
        "-eq" => Ok(parse_int(left)? == parse_int(right)?),
        "-ne" => Ok(parse_int(left)? != parse_int(right)?),
        "-lt" => Ok(parse_int(left)? < parse_int(right)?),
        "-le" => Ok(parse_int(left)? <= parse_int(right)?),
        "-gt" => Ok(parse_int(left)? > parse_int(right)?),
        "-ge" => Ok(parse_int(left)? >= parse_int(right)?),
        "-nt" | "-ot" | "-ef" => Ok(eval_file_binary(
            op,
            &env.resolve_path(left),
            &env.resolve_path(right),
        )),
        _ => Ok(false),
    }
}

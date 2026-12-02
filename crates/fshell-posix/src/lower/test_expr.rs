// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! `[[ … ]]` lowering.

use brush_parser::ast;
use fshell_core::Span;
use fshell_ir::{BinaryPredicate, TestExpr, UnaryPredicate};

use super::word::WordMode;
use super::{LowerError, Lowerer};

impl Lowerer {
    pub(super) fn test_expr(
        &self,
        expression: &ast::ExtendedTestExpr,
        fallback: &Span,
    ) -> Result<TestExpr, LowerError> {
        Ok(match expression {
            ast::ExtendedTestExpr::And(left, right) => TestExpr::And(
                Box::new(self.test_expr(left, fallback)?),
                Box::new(self.test_expr(right, fallback)?),
            ),
            ast::ExtendedTestExpr::Or(left, right) => TestExpr::Or(
                Box::new(self.test_expr(left, fallback)?),
                Box::new(self.test_expr(right, fallback)?),
            ),
            ast::ExtendedTestExpr::Not(expression) => {
                TestExpr::Not(Box::new(self.test_expr(expression, fallback)?))
            }
            ast::ExtendedTestExpr::Parenthesized(expression) => {
                TestExpr::Parenthesized(Box::new(self.test_expr(expression, fallback)?))
            }
            ast::ExtendedTestExpr::UnaryTest(predicate, operand) => TestExpr::Unary {
                predicate: unary(predicate),
                operand: self.word(operand, fallback, WordMode::Test)?,
            },
            ast::ExtendedTestExpr::BinaryTest(predicate, lhs, rhs) => TestExpr::Binary {
                predicate: binary(predicate),
                lhs: self.word(lhs, fallback, WordMode::Test)?,
                rhs: self.word(rhs, fallback, WordMode::Test)?,
            },
        })
    }
}

fn unary(predicate: &ast::UnaryPredicate) -> UnaryPredicate {
    match predicate {
        ast::UnaryPredicate::FileExists => UnaryPredicate::FileExists,
        ast::UnaryPredicate::FileExistsAndIsBlockSpecialFile => {
            UnaryPredicate::FileExistsAndIsBlockSpecialFile
        }
        ast::UnaryPredicate::FileExistsAndIsCharSpecialFile => {
            UnaryPredicate::FileExistsAndIsCharSpecialFile
        }
        ast::UnaryPredicate::FileExistsAndIsDir => UnaryPredicate::FileExistsAndIsDir,
        ast::UnaryPredicate::FileExistsAndIsRegularFile => {
            UnaryPredicate::FileExistsAndIsRegularFile
        }
        ast::UnaryPredicate::FileExistsAndIsSetgid => UnaryPredicate::FileExistsAndIsSetgid,
        ast::UnaryPredicate::FileExistsAndIsSymlink => UnaryPredicate::FileExistsAndIsSymlink,
        ast::UnaryPredicate::FileExistsAndHasStickyBit => UnaryPredicate::FileExistsAndHasStickyBit,
        ast::UnaryPredicate::FileExistsAndIsFifo => UnaryPredicate::FileExistsAndIsFifo,
        ast::UnaryPredicate::FileExistsAndIsReadable => UnaryPredicate::FileExistsAndIsReadable,
        ast::UnaryPredicate::FileExistsAndIsNotZeroLength => {
            UnaryPredicate::FileExistsAndIsNotZeroLength
        }
        ast::UnaryPredicate::FdIsOpenTerminal => UnaryPredicate::FdIsOpenTerminal,
        ast::UnaryPredicate::FileExistsAndIsSetuid => UnaryPredicate::FileExistsAndIsSetuid,
        ast::UnaryPredicate::ShellOptionEnabled => UnaryPredicate::ShellOptionEnabled,
        ast::UnaryPredicate::ShellVariableIsSetAndNameRef => {
            UnaryPredicate::ShellVariableIsSetAndNameRef
        }
        ast::UnaryPredicate::ShellVariableIsSetAndAssigned => {
            UnaryPredicate::ShellVariableIsSetAndAssigned
        }
        ast::UnaryPredicate::StringHasZeroLength => UnaryPredicate::StringHasZeroLength,
        ast::UnaryPredicate::StringHasNonZeroLength => UnaryPredicate::StringHasNonZeroLength,
        ast::UnaryPredicate::FileExistsAndIsWritable => UnaryPredicate::FileExistsAndIsWritable,
        ast::UnaryPredicate::FileExistsAndIsExecutable => UnaryPredicate::FileExistsAndIsExecutable,
        ast::UnaryPredicate::FileExistsAndOwnedByEffectiveGroupId => {
            UnaryPredicate::FileExistsAndOwnedByEffectiveGroupId
        }
        ast::UnaryPredicate::FileExistsAndModifiedSinceLastRead => {
            UnaryPredicate::FileExistsAndModifiedSinceLastRead
        }
        ast::UnaryPredicate::FileExistsAndOwnedByEffectiveUserId => {
            UnaryPredicate::FileExistsAndOwnedByEffectiveUserId
        }
        ast::UnaryPredicate::FileExistsAndIsSocket => UnaryPredicate::FileExistsAndIsSocket,
    }
}

fn binary(predicate: &ast::BinaryPredicate) -> BinaryPredicate {
    match predicate {
        ast::BinaryPredicate::FilesReferToSameDeviceAndInodeNumbers => {
            BinaryPredicate::FilesReferToSameDeviceAndInodeNumbers
        }
        ast::BinaryPredicate::LeftFileIsNewerOrExistsWhenRightDoesNot => {
            BinaryPredicate::LeftFileIsNewerOrExistsWhenRightDoesNot
        }
        ast::BinaryPredicate::LeftFileIsOlderOrDoesNotExistWhenRightDoes => {
            BinaryPredicate::LeftFileIsOlderOrDoesNotExistWhenRightDoes
        }
        ast::BinaryPredicate::StringExactlyMatchesPattern => {
            BinaryPredicate::StringExactlyMatchesPattern
        }
        ast::BinaryPredicate::StringDoesNotExactlyMatchPattern => {
            BinaryPredicate::StringDoesNotExactlyMatchPattern
        }
        ast::BinaryPredicate::StringMatchesRegex => BinaryPredicate::StringMatchesRegex,
        ast::BinaryPredicate::StringExactlyMatchesString => {
            BinaryPredicate::StringExactlyMatchesString
        }
        ast::BinaryPredicate::StringDoesNotExactlyMatchString => {
            BinaryPredicate::StringDoesNotExactlyMatchString
        }
        ast::BinaryPredicate::StringContainsSubstring => BinaryPredicate::StringContainsSubstring,
        ast::BinaryPredicate::LeftSortsBeforeRight => BinaryPredicate::LeftSortsBeforeRight,
        ast::BinaryPredicate::LeftSortsAfterRight => BinaryPredicate::LeftSortsAfterRight,
        ast::BinaryPredicate::ArithmeticEqualTo => BinaryPredicate::ArithmeticEqualTo,
        ast::BinaryPredicate::ArithmeticNotEqualTo => BinaryPredicate::ArithmeticNotEqualTo,
        ast::BinaryPredicate::ArithmeticLessThan => BinaryPredicate::ArithmeticLessThan,
        ast::BinaryPredicate::ArithmeticLessThanOrEqualTo => {
            BinaryPredicate::ArithmeticLessThanOrEqualTo
        }
        ast::BinaryPredicate::ArithmeticGreaterThan => BinaryPredicate::ArithmeticGreaterThan,
        ast::BinaryPredicate::ArithmeticGreaterThanOrEqualTo => {
            BinaryPredicate::ArithmeticGreaterThanOrEqualTo
        }
    }
}

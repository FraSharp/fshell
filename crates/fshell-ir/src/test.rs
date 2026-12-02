// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use crate::word::Word;
use serde::{Deserialize, Serialize};

/// A `[[ … ]]` expression: bash's extended test.
///
/// The source parser records no location for the operators, so the nodes carry
/// none: the [`Stmt::Test`](crate::Stmt::Test) holding the expression carries
/// the span, and each operand word carries its own.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum TestExpr {
    /// `left && right`.
    And(Box<TestExpr>, Box<TestExpr>),
    /// `left || right`.
    Or(Box<TestExpr>, Box<TestExpr>),
    /// `! expr`.
    Not(Box<TestExpr>),
    /// `( expr )`: grouping, not a subshell.
    Parenthesized(Box<TestExpr>),
    /// One operand and the predicate tested on it.
    Unary {
        predicate: UnaryPredicate,
        operand: Word,
    },
    /// Two operands and the predicate relating them.
    Binary {
        predicate: BinaryPredicate,
        lhs: Word,
        rhs: Word,
    },
}

/// A one-operand `[[ … ]]` predicate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum UnaryPredicate {
    /// `-e`: the path exists.
    FileExists,
    /// `-b`: the path exists and is a block device.
    FileExistsAndIsBlockSpecialFile,
    /// `-c`: the path exists and is a character device.
    FileExistsAndIsCharSpecialFile,
    /// `-d`: the path exists and is a directory.
    FileExistsAndIsDir,
    /// `-f`: the path exists and is a regular file.
    FileExistsAndIsRegularFile,
    /// `-g`: the path exists and has the setgid bit set.
    FileExistsAndIsSetgid,
    /// `-h` and `-L`: the path exists and is a symbolic link.
    FileExistsAndIsSymlink,
    /// `-k`: the path exists and has the sticky bit set.
    FileExistsAndHasStickyBit,
    /// `-p`: the path exists and is a fifo.
    FileExistsAndIsFifo,
    /// `-r`: the path exists and is readable.
    FileExistsAndIsReadable,
    /// `-s`: the path exists and is not empty.
    FileExistsAndIsNotZeroLength,
    /// `-t`: the operand is a file descriptor open on a terminal.
    FdIsOpenTerminal,
    /// `-u`: the path exists and has the setuid bit set.
    FileExistsAndIsSetuid,
    /// `-w`: the path exists and is writable.
    FileExistsAndIsWritable,
    /// `-x`: the path exists and is executable.
    FileExistsAndIsExecutable,
    /// `-G`: the path exists and is owned by the effective group.
    FileExistsAndOwnedByEffectiveGroupId,
    /// `-N`: the path exists and was modified since it was last read.
    FileExistsAndModifiedSinceLastRead,
    /// `-O`: the path exists and is owned by the effective user.
    FileExistsAndOwnedByEffectiveUserId,
    /// `-S`: the path exists and is a socket.
    FileExistsAndIsSocket,
    /// `-o`: the shell option is enabled.
    ShellOptionEnabled,
    /// `-v`: the named variable is set and assigned.
    ShellVariableIsSetAndAssigned,
    /// `-R`: the named variable is set and is a name reference.
    ShellVariableIsSetAndNameRef,
    /// `-z`: the string is empty.
    StringHasZeroLength,
    /// `-n`: the string is not empty.
    StringHasNonZeroLength,
}

/// A two-operand `[[ … ]]` predicate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum BinaryPredicate {
    /// `-ef`: both paths name the same device and inode.
    FilesReferToSameDeviceAndInodeNumbers,
    /// `-nt`: the left path is newer than the right, or exists where the
    /// right one does not.
    LeftFileIsNewerOrExistsWhenRightDoesNot,
    /// `-ot`: the left path is older than the right, or does not exist where
    /// the right one does.
    LeftFileIsOlderOrDoesNotExistWhenRightDoes,
    /// `==`: the left string matches the right pattern.
    StringExactlyMatchesPattern,
    /// `!=`: the left string does not match the right pattern.
    StringDoesNotExactlyMatchPattern,
    /// `=~`: the left string matches the regular expression.
    StringMatchesRegex,
    /// `=`: the left string equals the right one, with no pattern syntax.
    StringExactlyMatchesString,
    /// `!=`: the left string differs from the right one.
    StringDoesNotExactlyMatchString,
    /// The left string contains the right one.
    StringContainsSubstring,
    /// `<`: the left string sorts before the right one.
    LeftSortsBeforeRight,
    /// `>`: the left string sorts after the right one.
    LeftSortsAfterRight,
    /// `-eq`.
    ArithmeticEqualTo,
    /// `-ne`.
    ArithmeticNotEqualTo,
    /// `-lt`.
    ArithmeticLessThan,
    /// `-le`.
    ArithmeticLessThanOrEqualTo,
    /// `-gt`.
    ArithmeticGreaterThan,
    /// `-ge`.
    ArithmeticGreaterThanOrEqualTo,
}

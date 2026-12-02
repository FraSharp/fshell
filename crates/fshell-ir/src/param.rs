// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use crate::arith::Arith;
use crate::word::Word;
use fshell_core::Span;
use serde::{Deserialize, Serialize};

/// One parameter expansion written as a word fragment: `${name}`, the short
/// `$name`, `$1`, `$@` and every operator bash accepts inside the braces.
///
/// The quoting of the fragment holding the expansion decides how the result is
/// used: `"$@"` yields one word per element, unquoted `$@` splits and globs,
/// and `"$*"` joins the elements with the first `IFS` character.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ParamExpansion {
    pub name: ParamName,
    /// `${!x}`: the parameter's value names the variable to expand.
    pub indirect: bool,
    pub op: ParamOp,
    pub span: Span,
}

/// Which parameter an expansion reads.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ParamName {
    /// `$name` and `${name}`.
    Variable(String),
    /// `$1` and `${1}`: the n-th positional parameter, counting from one.
    Positional(u32),
    /// `$@` and `$*`: every positional parameter. `join` is true for `$*`,
    /// which joins the elements with the first `IFS` character, and false for
    /// `$@`, which keeps them separate.
    AllPositional { join: bool },
    /// `$#`: the number of positional parameters.
    PositionalCount,
    /// `$?`: the last exit status.
    Status,
    /// `$-`: the option flags.
    OptionFlags,
    /// `$$`: the shell's process ID.
    ProcessId,
    /// `$!`: the process ID of the last background command.
    LastBackground,
    /// `$0`: the shell or script name.
    ShellName,
    /// `${a[subscript]}`: one array element; the subscript stays a word
    /// because an indexed array evaluates it and an associative array uses
    /// its expanded text as the key.
    Element { name: String, index: Word },
    /// `${a[@]}` and `${a[*]}`: every element. `join` is true for `[*]`.
    Elements { name: String, join: bool },
    /// `${!pre*}` and `${!pre@}`: the names of the set variables that begin
    /// with `prefix`. `join` is true for `*`.
    NamesWithPrefix { prefix: String, join: bool },
    /// `${!a[@]}` and `${!a[*]}`: the keys of an array. `join` is true for
    /// `[*]`.
    Keys { name: String, join: bool },
}

/// What an expansion does with the parameter's value.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ParamOp {
    /// No operator: the value itself.
    Value,
    /// `${x-d}` (`colon` false) and `${x:-d}` (true): the default when the
    /// parameter is unset, or unset or empty.
    Default { colon: bool, value: Word },
    /// `${x=d}` and `${x:=d}`: the same test, assigning the default.
    Assign { colon: bool, value: Word },
    /// `${x?m}` and `${x:?m}`: fail with the message, or the shell's standard
    /// one when none is written.
    Error { colon: bool, message: Option<Word> },
    /// `${x+a}` and `${x:+a}`: the alternative when the parameter is set, or
    /// set and non-empty.
    Alternative { colon: bool, value: Word },
    /// `${#x}`: the length of the value.
    Length,
    /// `${x#p}` (`longest` false) and `${x##p}` (true): remove a matching
    /// prefix.
    RemovePrefix {
        longest: bool,
        /// A missing pattern removes nothing.
        pattern: Option<Word>,
    },
    /// `${x%p}` (`longest` false) and `${x%%p}` (true): remove a matching
    /// suffix.
    RemoveSuffix {
        longest: bool,
        pattern: Option<Word>,
    },
    /// `${x:o}` and `${x:o:l}`: a substring, offset first. A negative offset
    /// counts from the end.
    Substring {
        offset: Box<Arith>,
        length: Option<Box<Arith>>,
    },
    /// `${x/p/r}` and its anchored and global forms.
    Replace {
        pattern: Word,
        /// A missing replacement deletes the match.
        replacement: Option<Word>,
        mode: ReplaceMode,
    },
    /// `${x^p}`, `${x^^p}`, `${x,p}` and `${x,,p}`: change the case.
    Case {
        mode: CaseMode,
        /// True for the `^^` and `,,` forms, which change every match.
        all: bool,
        /// Without a pattern, the first character is changed.
        pattern: Option<Word>,
    },
    /// `${x@Q}` and the other transformations.
    Transform(TransformOp),
}

/// Where a replacement matches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ReplaceMode {
    /// `${x/p/r}`: the first match.
    First,
    /// `${x//p/r}`: every match.
    All,
    /// `${x/#p/r}`: a match at the start only.
    Prefix,
    /// `${x/%p/r}`: a match at the end only.
    Suffix,
}

/// Which way a case change goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CaseMode {
    /// `^` and `^^`.
    Upper,
    /// `,` and `,,`.
    Lower,
}

/// The transformation an `@` operator applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TransformOp {
    /// `@u`: capitalise the first character.
    CapitalizeInitial,
    /// `@E`: expand escape sequences as `$'…'` would.
    ExpandEscapeSequences,
    /// `@K` (`separate_words` false) and `@k` (true): quote, expanding
    /// arrays.
    QuoteWithArraysExpanded { separate_words: bool },
    /// `@P`: apply prompt expansion.
    PromptExpand,
    /// `@Q`: quote the value so it reads back as the same word.
    Quoted,
    /// `@A`: render as an assignment.
    ToAssignmentLogic,
    /// `@a`: render the value's attribute flags.
    ToAttributeFlags,
    /// `@L`: lowercase.
    ToLowerCase,
    /// `@U`: uppercase.
    ToUpperCase,
}

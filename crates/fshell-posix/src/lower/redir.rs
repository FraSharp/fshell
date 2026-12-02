// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! POSIX redirection lowering.

use brush_parser::ast;
use fshell_core::{ProcessSubstDirection, Span};
use fshell_ir::{Descriptor, DupDirection, Expr, FileMode, Redir, RedirKind};

use super::word::WordMode;
use super::{LowerError, Lowerer};

const NOTE: &str = "brush records no span for a redirection";

impl Lowerer {
    pub(super) fn redirects(
        &self,
        list: &ast::RedirectList,
        fallback: &Span,
    ) -> Result<Vec<Redir>, LowerError> {
        let mut redirects = Vec::new();
        for redirect in &list.0 {
            redirects.push(self.redirect(redirect, fallback)?);
        }
        Ok(redirects)
    }

    pub(super) fn redirect(
        &self,
        redirect: &ast::IoRedirect,
        fallback: &Span,
    ) -> Result<Redir, LowerError> {
        Ok(match redirect {
            ast::IoRedirect::File(fd, kind, target) => {
                let fd = *fd;
                match kind {
                    ast::IoFileRedirectKind::DuplicateInput => Redir::without_source(
                        fd,
                        RedirKind::Dup {
                            direction: DupDirection::Input,
                            target: self.descriptor(target, fallback)?,
                        },
                        NOTE,
                    ),
                    ast::IoFileRedirectKind::DuplicateOutput => Redir::without_source(
                        fd,
                        RedirKind::Dup {
                            direction: DupDirection::Output,
                            target: self.descriptor(target, fallback)?,
                        },
                        NOTE,
                    ),
                    ast::IoFileRedirectKind::Read => Redir::without_source(
                        fd,
                        RedirKind::File {
                            path: self.target(target, fallback)?,
                            mode: FileMode::Read,
                        },
                        NOTE,
                    ),
                    ast::IoFileRedirectKind::Write => Redir::without_source(
                        fd,
                        RedirKind::File {
                            path: self.target(target, fallback)?,
                            mode: FileMode::Write,
                        },
                        NOTE,
                    ),
                    ast::IoFileRedirectKind::Append => Redir::without_source(
                        fd,
                        RedirKind::File {
                            path: self.target(target, fallback)?,
                            mode: FileMode::Append,
                        },
                        NOTE,
                    ),
                    ast::IoFileRedirectKind::ReadAndWrite => Redir::without_source(
                        fd,
                        RedirKind::File {
                            path: self.target(target, fallback)?,
                            mode: FileMode::ReadWrite,
                        },
                        NOTE,
                    ),
                    ast::IoFileRedirectKind::Clobber => Redir::without_source(
                        fd,
                        RedirKind::File {
                            path: self.target(target, fallback)?,
                            mode: FileMode::Clobber,
                        },
                        NOTE,
                    ),
                }
            }
            ast::IoRedirect::HereDocument(fd, document) => {
                let document_span = document
                    .here_end
                    .loc
                    .as_ref()
                    .map_or_else(|| fallback.clone(), |loc| self.span(loc));
                let delimiter = self.word(&document.here_end, &document_span, WordMode::Literal)?;
                let content = self.here_document_content(document, fallback)?;
                Redir::without_source(
                    *fd,
                    RedirKind::Heredoc {
                        delimiter,
                        content,
                        strip_tabs: document.remove_tabs,
                        quoted: !document.requires_expansion,
                    },
                    NOTE,
                )
            }
            ast::IoRedirect::HereString(fd, word) => Redir::without_source(
                *fd,
                RedirKind::HereString(Expr::Word(self.word(word, fallback, WordMode::Redirect)?)),
                NOTE,
            ),
            ast::IoRedirect::OutputAndError(word, append) => Redir::without_source(
                None,
                RedirKind::Both {
                    path: Expr::Word(self.word(word, fallback, WordMode::Redirect)?),
                    append: *append,
                },
                NOTE,
            ),
        })
    }

    fn here_document_content(
        &self,
        document: &ast::IoHereDocument,
        fallback: &Span,
    ) -> Result<fshell_ir::Word, LowerError> {
        let base = self.here_document_start(document);
        let span = base.map_or_else(
            || fallback.clone(),
            |base| self.char_span(base, base + document.doc.value.chars().count()),
        );
        if document.requires_expansion {
            crate::lower::word::validate_here_document_expansions(&document.doc.value)
                .map_err(|message| LowerError::syntax(message, &span))?;
            self.word_text(&document.doc.value, base, &span, WordMode::Heredoc)
        } else {
            Ok(self.literal_word(&document.doc.value, &span))
        }
    }

    fn here_document_start(&self, document: &ast::IoHereDocument) -> Option<usize> {
        let end = document.here_end.loc.as_ref()?.end.index;
        let offset = self.char_offsets.get(end).copied()?;
        let rest = &self.text[offset..];
        let newline = rest.find('\n')?;
        let start = offset + newline + 1;
        Some(self.text[..start].chars().count())
    }

    fn target(
        &self,
        target: &ast::IoFileRedirectTarget,
        fallback: &Span,
    ) -> Result<Expr, LowerError> {
        Ok(match target {
            ast::IoFileRedirectTarget::Filename(word) => {
                Expr::Word(self.word(word, fallback, WordMode::Redirect)?)
            }
            ast::IoFileRedirectTarget::Fd(fd) => {
                Expr::Word(self.literal_word(&fd.to_string(), fallback))
            }
            ast::IoFileRedirectTarget::Duplicate(word) => {
                Expr::Word(self.word(word, fallback, WordMode::Redirect)?)
            }
            ast::IoFileRedirectTarget::ProcessSubstitution(kind, subshell) => Expr::ProcSub {
                direction: match kind {
                    ast::ProcessSubstitutionKind::Read => ProcessSubstDirection::Input,
                    ast::ProcessSubstitutionKind::Write => ProcessSubstDirection::Output,
                },
                body: self.statements(&subshell.list, fallback)?,
                span: self.node_span(subshell, fallback),
            },
        })
    }

    fn descriptor(
        &self,
        target: &ast::IoFileRedirectTarget,
        fallback: &Span,
    ) -> Result<Descriptor, LowerError> {
        Ok(match target {
            ast::IoFileRedirectTarget::Fd(fd) => Descriptor::Fd(*fd),
            ast::IoFileRedirectTarget::Duplicate(word) => {
                let value = word.value.as_str();
                if value == "-" {
                    Descriptor::Close
                } else if let Some(moved) = value.strip_suffix('-') {
                    match moved.parse() {
                        Ok(fd) => Descriptor::Move(fd),
                        Err(_) => self.dynamic(word, fallback)?,
                    }
                } else {
                    match value.parse() {
                        Ok(fd) => Descriptor::Fd(fd),
                        Err(_) => self.dynamic(word, fallback)?,
                    }
                }
            }
            ast::IoFileRedirectTarget::Filename(word) => self.dynamic(word, fallback)?,
            ast::IoFileRedirectTarget::ProcessSubstitution(_, _) => {
                return Err(LowerError::unsupported(
                    "a process substitution is not a duplicated descriptor",
                    fallback,
                ));
            }
        })
    }

    fn dynamic(&self, word: &ast::Word, fallback: &Span) -> Result<Descriptor, LowerError> {
        Ok(Descriptor::Dynamic(self.word(
            word,
            fallback,
            WordMode::Redirect,
        )?))
    }
}

// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use crate::repo::{Error, Repository};

#[derive(Debug, Clone)]
pub struct HeadInfo {
    pub branch: Option<String>,
    /// The commit HEAD names; `None` on a branch with no commit yet.
    pub oid: Option<[u8; 20]>,
    pub detached: bool,
}

impl HeadInfo {
    /// What a prompt shows for HEAD: the branch, or a detached commit's
    /// abbreviated id.
    pub fn label(&self) -> String {
        match (&self.branch, self.oid) {
            (Some(branch), _) => branch.clone(),
            (None, Some(oid)) => format!("{}...", &fshell_hash::hex::encode(oid.as_slice())[..7]),
            (None, None) => "HEAD".to_string(),
        }
    }
}

impl Repository {
    pub fn head(&self) -> Result<HeadInfo, Error> {
        let head = self
            .inner
            .head()
            .map_err(|error| Error::InvalidRef(error.to_string()))?;
        let oid = match head.id() {
            Some(id) => Some(
                id.as_bytes()
                    .try_into()
                    .map_err(|_| Error::UnsupportedObjectHash(id.kind().to_string()))?,
            ),
            None => None,
        };
        let branch = head.referent_name().and_then(|name| {
            name.as_bstr()
                .strip_prefix(b"refs/heads/")
                .map(String::from_utf8_lossy)
                .map(|name| name.into_owned())
        });

        Ok(HeadInfo {
            branch,
            oid,
            detached: head.is_detached(),
        })
    }
}

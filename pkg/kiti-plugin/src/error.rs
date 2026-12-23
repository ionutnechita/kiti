// SPDX-License-Identifier: Apache-2.0

use std::fmt;

/// How the engine should react to a failure.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub enum PluginErrorKind {
    /// The input does not match the plugin's schema. Never retried.
    InvalidInput,
    /// A transient problem (network, busy resource); retried when the step
    /// allows retries.
    Retryable,
    /// Retrying will not help.
    Fatal,
}

/// A plugin failure. The message is shown to the user; it must not contain
/// secrets.
#[derive(Debug, thiserror::Error, miette::Diagnostic)]
#[error("{message}")]
#[diagnostic(code(kiti::plugin::failed))]
pub struct PluginError {
    pub kind: PluginErrorKind,
    pub message: String,
    #[source]
    pub source: Option<Box<dyn std::error::Error + Send + Sync>>,
}

impl PluginError {
    pub fn new(kind: PluginErrorKind, message: impl fmt::Display) -> Self {
        Self {
            kind,
            message: message.to_string(),
            source: None,
        }
    }

    pub fn fatal(message: impl fmt::Display) -> Self {
        Self::new(PluginErrorKind::Fatal, message)
    }

    pub fn retryable(message: impl fmt::Display) -> Self {
        Self::new(PluginErrorKind::Retryable, message)
    }

    pub fn invalid_input(message: impl fmt::Display) -> Self {
        Self::new(PluginErrorKind::InvalidInput, message)
    }

    /// Wrap `source`, keeping its message (and causes) for the report.
    #[must_use]
    pub fn with_source(mut self, source: impl std::error::Error + Send + Sync + 'static) -> Self {
        self.source = Some(Box::new(source));
        self
    }

    /// Message followed by every cause, `: `-separated.
    pub fn chain(&self) -> String {
        let mut out = self.message.clone();
        let mut cur: Option<&(dyn std::error::Error + 'static)> = match &self.source {
            Some(s) => Some(s.as_ref()),
            None => None,
        };
        while let Some(e) = cur {
            let msg = e.to_string();
            if !out.contains(&msg) {
                out.push_str(": ");
                out.push_str(&msg);
            }
            cur = e.source();
        }
        out
    }

    pub fn is_retryable(&self) -> bool {
        self.kind == PluginErrorKind::Retryable
    }
}

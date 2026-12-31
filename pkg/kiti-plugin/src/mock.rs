// SPDX-License-Identifier: Apache-2.0
//! A scriptable plugin for tests and rehearsals.
//!
//! A [`Mock`] records every input it receives and answers with a fixed
//! output (by default the input itself). It can be made to fail a number of
//! times first, to sleep, or to fail for good.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use serde_json::Value;

use crate::{Plugin, PluginContext, PluginError, PluginErrorKind, PluginInfo, PluginOrigin};

#[derive(Debug, Default)]
struct State {
    calls: Vec<Value>,
    failures_left: u32,
}

/// See the [module docs](self).
#[derive(Clone, Debug)]
pub struct Mock {
    name: String,
    output: Option<Value>,
    fail_times: u32,
    fail_kind: PluginErrorKind,
    always_fail: bool,
    delay: Duration,
    reusable: bool,
    origin: PluginOrigin,
    notice: Option<String>,
    state: Arc<Mutex<State>>,
}

impl Mock {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            output: None,
            fail_times: 0,
            fail_kind: PluginErrorKind::Retryable,
            always_fail: false,
            delay: Duration::ZERO,
            reusable: true,
            origin: PluginOrigin::Builtin,
            notice: None,
            state: Arc::default(),
        }
    }

    /// Answer with `output` instead of echoing the input.
    #[must_use]
    pub fn output(mut self, output: Value) -> Self {
        self.output = Some(output);
        self
    }

    /// Fail the first `n` calls with a retryable error.
    #[must_use]
    pub fn fail_first(mut self, n: u32) -> Self {
        self.fail_times = n;
        self.state.lock().expect("mock state").failures_left = n;
        self
    }

    /// Fail every call with a fatal error.
    #[must_use]
    pub fn always_fail(mut self) -> Self {
        self.always_fail = true;
        self.fail_kind = PluginErrorKind::Fatal;
        self
    }

    #[must_use]
    pub fn delay(mut self, delay: Duration) -> Self {
        self.delay = delay;
        self
    }

    #[must_use]
    pub fn reusable(mut self, reusable: bool) -> Self {
        self.reusable = reusable;
        self
    }

    #[must_use]
    pub fn origin(mut self, origin: PluginOrigin) -> Self {
        self.origin = origin;
        self
    }

    /// Send `message` through [`PluginContext::notify`] on every call.
    #[must_use]
    pub fn notice(mut self, message: impl Into<String>) -> Self {
        self.notice = Some(message.into());
        self
    }

    /// Inputs received so far, in call order.
    pub fn calls(&self) -> Vec<Value> {
        self.state.lock().expect("mock state").calls.clone()
    }

    pub fn into_plugin(self) -> Arc<dyn Plugin> {
        Arc::new(self)
    }
}

#[async_trait]
impl Plugin for Mock {
    fn info(&self) -> PluginInfo {
        PluginInfo {
            name: self.name.clone(),
            description: format!("mock for {}", self.name),
            input: schemars::json_schema!(true),
            output: schemars::json_schema!(true),
            reusable: self.reusable,
            origin: self.origin.clone(),
        }
    }

    fn validate(&self, _input: &Value) -> Result<(), PluginError> {
        Ok(())
    }

    async fn run(&self, ctx: &PluginContext, input: Value) -> Result<Value, PluginError> {
        let fail = {
            let mut s = self.state.lock().expect("mock state");
            s.calls.push(input.clone());
            if s.failures_left > 0 {
                s.failures_left -= 1;
                true
            } else {
                self.always_fail
            }
        };
        if let Some(m) = &self.notice {
            ctx.notify(m);
        }
        if !self.delay.is_zero() {
            tokio::select! {
                () = tokio::time::sleep(self.delay) => {}
                () = ctx.cancel.cancelled() => return Err(PluginError::fatal("cancelled")),
            }
        }
        if fail {
            return Err(PluginError::new(
                self.fail_kind,
                format!("{} failed (mock)", self.name),
            ));
        }
        Ok(self.output.clone().unwrap_or(input))
    }
}

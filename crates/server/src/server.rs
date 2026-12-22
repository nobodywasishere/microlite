mod dispatch;
mod host;
mod params;
#[cfg(test)]
mod project;
mod protocol;
mod symbols;
use crate::{project::Project, world::OpenFile};
pub use host::HostOperation;
use microlite_analysis::*;
pub use protocol::{DocumentExt, SpanExt};
use serde_json::{Value, json};
pub use symbols::IndexExt;
struct ClientState {
    compact_unknowns: bool,
    completion_label_details: bool,
    nested_symbols: bool,
}

impl Default for ClientState {
    fn default() -> Self {
        Self {
            compact_unknowns: true,
            completion_label_details: false,
            // Embedders that skip initialize read the nested outline.
            nested_symbols: true,
        }
    }
}

/// Session preferences and wire dispatch. Existing embedders can continue
/// calling host operations through Server.
#[derive(Default)]
pub struct Server {
    client: ClientState,
    host: AnalysisHost,
}

impl std::ops::Deref for Server {
    type Target = AnalysisHost;
    fn deref(&self) -> &AnalysisHost {
        &self.host
    }
}
impl std::ops::DerefMut for Server {
    fn deref_mut(&mut self) -> &mut AnalysisHost {
        &mut self.host
    }
}

impl Server {
    #[doc(hidden)]
    pub fn inspect_programs(&self) -> Value {
        json!(self.host.program_report())
    }

    // Only read requests can be interrupted. Even an already-cancelled
    // caller must apply document and project changes in their original order.
    pub fn request_cancellable(
        &mut self,
        message: Value,
        cancelled: impl Fn() -> bool + Send + Sync + 'static,
    ) -> Option<Value> {
        if message.get("id").is_none() || !Self::is_query(message["method"].as_str()?) {
            return self.request(message);
        }
        self.host.set_cancellation(Some(Box::new(cancelled)));
        let reply = self.request(message);
        self.host.set_cancellation(None);
        reply
    }

    pub fn request(&mut self, message: Value) -> Option<Value> {
        let method = message["method"].as_str()?;
        let params = &message["params"];
        let response = if self.cancelled() {
            Err(dispatch::CANCELLED)
        } else {
            let response = profile::message(method, || self.dispatch(method, params));
            if self.cancelled() {
                Err(dispatch::CANCELLED)
            } else {
                response
            }
        };
        let id = message.get("id")?;
        Some(match response {
            Ok(result) => json!({"jsonrpc":"2.0","id":id,"result":result}),
            Err((code, reason)) => {
                json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":reason}})
            }
        })
    }

    // Apply a native document notification exactly once. The stored version
    // tells us whether a change took effect. An editor can reopen at version 1.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn sync_and_publish(
        &mut self,
        method: &str,
        params: &Value,
        versioned: bool,
    ) -> Option<Value> {
        let uri = params["textDocument"]["uri"].as_str()?;
        let before = self.open_file(uri).map(|f| f.doc.version);
        self.dispatch(method, params).ok()?;
        let after = self.open_file(uri).map(|f| f.doc.version);
        if before == after && method != "textDocument/didOpen" {
            return None;
        }
        let diagnostics = if after.is_some() {
            self.dispatch("textDocument/diagnostic", params).ok()?["items"].take()
        } else {
            json!([])
        };
        let mut params = json!({"uri":uri,"diagnostics":diagnostics});
        if versioned {
            params["version"] = after.or(before)?.into();
        }
        Some(json!({"jsonrpc":"2.0","method":"textDocument/publishDiagnostics","params":params}))
    }
}

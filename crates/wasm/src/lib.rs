//! One reusable UTF-8 JSON buffer per worker, shared across the WASM boundary.
#![cfg(target_arch = "wasm32")]

use microlite_server::Server;
use std::cell::RefCell;

// The worker cannot process messages while executing WASM. The host can
// still signal the current request through a shared cancellation flag.
#[link(wasm_import_module = "microlite")]
unsafe extern "C" {
    fn cancelled() -> i32;
}

thread_local! {
    static BUFFER: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    static SERVER: RefCell<Server> = RefCell::new(Server::default());
}

#[unsafe(no_mangle)]
pub extern "C" fn request_buffer(len: usize) -> *mut u8 {
    BUFFER.with_borrow_mut(|buf| {
        buf.resize(len, 0);
        buf.as_mut_ptr()
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn dispatch(cancellable: bool) -> usize {
    BUFFER.with_borrow_mut(|buf| {
        let request = serde_json::from_slice(buf).expect("host sends JSON");
        let reply = SERVER.with_borrow_mut(|server| {
            if cancellable {
                // SAFETY: the host import reads one flag, never WASM memory.
                server.request_cancellable(request, || unsafe { cancelled() != 0 })
            } else {
                server.request(request)
            }
        });
        buf.clear();
        if let Some(reply) = reply {
            serde_json::to_writer(&mut *buf, &reply).unwrap();
        }
        buf.len()
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn response_buffer() -> *const u8 {
    BUFFER.with_borrow(|buf| buf.as_ptr())
}

// Cache bytes go directly between the host and the existing transfer buffer.
// They never pass through JSON or become a language-server request.
#[unsafe(no_mangle)]
pub extern "C" fn load_cache(kind: u32) {
    BUFFER.with_borrow(|buf| {
        SERVER.with_borrow_mut(|server| match kind {
            0 => server.load_sdk_cache(buf),
            1 => server.load_project_cache(buf),
            2 => server.load_graph_cache(buf),
            _ => (),
        })
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn finish_cache(kind: u32) -> usize {
    BUFFER.with_borrow_mut(|buf| {
        let bytes = SERVER.with_borrow_mut(|server| match kind {
            0 => server.finish_sdk_cache(),
            1 => server.finish_project_cache(),
            2 => server.take_graph_cache(),
            _ => None,
        });
        let Some(data) = bytes else { return 0 };
        *buf = data;
        buf.len()
    })
}

// This entry point is private to the worker. Never accept host operations
// via dispatch(), even when a caller supplies both "op" and "method".
#[unsafe(no_mangle)]
pub extern "C" fn host_operation() -> usize {
    BUFFER.with_borrow_mut(|buf| {
        let result = serde_json::from_slice(buf)
            .ok()
            .and_then(|op| SERVER.with_borrow_mut(|server| server.host(op)));
        buf.clear();
        if let Some(value) = result {
            serde_json::to_writer(&mut *buf, &value).unwrap();
        }
        buf.len()
    })
}

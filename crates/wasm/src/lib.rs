//! One reusable UTF-8 JSON buffer per worker, shared across the WASM boundary.
#![cfg(target_arch = "wasm32")]

use microlite_server::Server;
use std::cell::RefCell;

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
pub extern "C" fn dispatch() -> usize {
    BUFFER.with_borrow_mut(|buf| {
        let request = serde_json::from_slice(buf).expect("host sends JSON");
        let reply = SERVER.with_borrow_mut(|server| server.request(request));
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

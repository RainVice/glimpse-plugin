use glimpse_plugin_sdk::{PluginRequest, PluginResponse, PropertyItem};

#[unsafe(no_mangle)]
pub extern "C" fn glimpse_alloc(len: usize) -> *mut u8 {
    let mut buf = Vec::<u8>::with_capacity(len);
    let ptr = buf.as_mut_ptr();
    std::mem::forget(buf);
    ptr
}

#[unsafe(no_mangle)]
pub extern "C" fn glimpse_handle(ptr: *const u8, len: usize) -> u64 {
    // SAFETY: Host allocates request payload via `glimpse_alloc`.
    let input = unsafe { std::slice::from_raw_parts(ptr, len) };
    let resp = match serde_json::from_slice::<PluginRequest>(input) {
        Ok(PluginRequest::InspectProperties { path }) => PluginResponse::Properties {
            properties: vec![PropertyItem::new(
                "WASM Inspector",
                path.display().to_string(),
            )],
        },
        Ok(_) => PluginResponse::Error {
            message: "unsupported request".into(),
        },
        Err(err) => PluginResponse::Error {
            message: err.to_string(),
        },
    };
    let out = serde_json::to_vec(&resp).unwrap_or_default().into_boxed_slice();
    let out_len = out.len() as u64;
    let out_ptr = Box::into_raw(out) as *mut u8 as u64;
    (out_ptr << 32) | (out_len & 0xFFFF_FFFF)
}

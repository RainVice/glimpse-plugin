use glimpse_plugin_sdk::{
    InspectorExtractRequest, InspectorExtractResponse, InspectorField, InspectorSection,
    PluginRequest, PluginResponse, cap,
};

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
        Ok(PluginRequest::InvokeCapability {
            capability,
            payload,
        }) if capability == cap::INSPECTOR_EXTRACT => {
            match serde_json::from_value::<InspectorExtractRequest>(payload) {
                Ok(req) => {
                    let out = InspectorExtractResponse {
                        sections: vec![InspectorSection {
                            id: "wasm-example".into(),
                            title: "WASM Inspector".into(),
                            priority: 30,
                            fields: vec![InspectorField::kv(
                                "Inspected Path",
                                req.path.display().to_string(),
                            )],
                        }],
                    };
                    PluginResponse::Capability {
                        payload: serde_json::to_value(out).unwrap_or_default(),
                    }
                }
                Err(err) => PluginResponse::Error {
                    message: err.to_string(),
                },
            }
        }
        Ok(_) => PluginResponse::Error {
            message: "unsupported request".into(),
        },
        Err(err) => PluginResponse::Error {
            message: err.to_string(),
        },
    };
    let out = serde_json::to_vec(&resp)
        .unwrap_or_default()
        .into_boxed_slice();
    let out_len = out.len() as u64;
    let out_ptr = Box::into_raw(out) as *mut u8 as u64;
    (out_ptr << 32) | (out_len & 0xFFFF_FFFF)
}

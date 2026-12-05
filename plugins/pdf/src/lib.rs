mod decoder;

glimpse_plugin_common::export_stateful_plugin!(
    "dev.glimpse.pdf",
    decoder::PdfSession,
    decoder::open_pdf,
    decoder::dispatch_pdf
);

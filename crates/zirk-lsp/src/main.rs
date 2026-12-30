//! # zirk-lsp
//!
//! **Responsibility:** the `zirk-lsp` executable — the Zirk language server.
//! It serves the editor-facing capabilities (diagnostics, hover, symbols,
//! formatting) over LSP on stdio, backed by the compiler's own frontend.
//!
//! **Boundary:** the binary is a thin shell; the server implementation lives
//! in the `zirk_lsp` library where tests can drive it without a pipe.

fn main() {
    zirk_cli::on_compiler_stack(|| {
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .thread_stack_size(zirk_cli::COMPILER_STACK_BYTES)
            .build()
            .expect("start the language server runtime")
            .block_on(serve());
    });
}

async fn serve() {
    let stdin = tokio::io::stdin();
    let stdout = tokio::io::stdout();

    let (service, socket) = zirk_lsp::service();
    tower_lsp::Server::new(stdin, stdout, socket)
        .serve(service)
        .await;
}

//! Benchmark entry point; the same as `mnemosyne bench` with its default paths.

fn main() -> anyhow::Result<()> {
    let quick = std::env::args().any(|a| a == "--quick");
    mnemosyne_proxy::bench::run_to_files(
        std::path::Path::new("site/public/demo/bench.json"),
        std::path::Path::new("site/public/demo/constellation.json"),
        Some(std::path::Path::new("site/public/demo/corpus.json")),
        Some(std::path::Path::new("site/public/demo/latency.json")),
        quick,
    )
}

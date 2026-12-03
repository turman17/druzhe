//! `druzhe`: the same program as `bagent`, under its new name.

#[tokio::main]
async fn main() {
    std::process::exit(bagent::commands::main().await);
}

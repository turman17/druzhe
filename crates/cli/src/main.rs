#[tokio::main]
async fn main() {
    std::process::exit(bagent::commands::main().await);
}

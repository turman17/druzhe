use clap::Parser;

#[tokio::main]
async fn main() {
    // Chrome starts the native messaging host with the caller's origin as argv[1].
    if let Some(origin) = std::env::args()
        .nth(1)
        .filter(|a| a.starts_with("chrome-extension://"))
    {
        std::process::exit(bagent::bridge::main(&origin).await);
    }
    let cli = bagent::commands::Cli::parse();
    match bagent::commands::run(cli).await {
        Ok(code) => std::process::exit(code),
        Err(e) => {
            eprintln!("error: {e:#}");
            std::process::exit(1);
        }
    }
}

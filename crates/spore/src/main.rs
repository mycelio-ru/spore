use anyhow::Result;
use cli::Cli;

fn main() -> Result<()> {
    // Dropping the Tokio runtime joins blocking inference workers before ORT releases CUDA.
    let result = run();
    inference::shutdown();
    result
}

#[tokio::main]
async fn run() -> Result<()> {
    Cli::run().await.map_err(Into::into)
}

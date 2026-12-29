use crate::Error;
use server::{config::Config, server::Server};
use std::path::PathBuf;

pub async fn run(config_path: PathBuf) -> Result<(), Error> {
    let config = Config::new(config_path).map_err(Error::Config)?;
    Server::new(config).start().await.map_err(Error::Server)
}

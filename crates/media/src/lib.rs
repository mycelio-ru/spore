//! FFmpeg-backed media capture and recording.
pub mod grabber;
mod process;
pub mod recorder;
pub use grabber::Grabber;
pub use process::Interrupt;
pub use recorder::Recorder;

use ffmpeg_sidecar::command::FfmpegCommand;

fn ffmpeg() -> FfmpegCommand {
    let mut command = FfmpegCommand::new_with_path("ffmpeg");
    command.args(["-hide_banner", "-loglevel", "error", "-nostdin"]);
    command
}

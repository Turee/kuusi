use std::process::ExitCode;

fn main() -> ExitCode {
    match kuusi::run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

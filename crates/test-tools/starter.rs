//! Starts the script that lies next to this program and has its name, with Git Bash. See `stand_in.rs`.

fn main() {
    let program = std::env::current_exe().unwrap();
    let bash = std::fs::read_to_string(program.with_extension("bash")).unwrap();
    let script = program.with_extension("sh").display().to_string().replace('\\', "/");
    // As arguments Git Bash would read them once more: it looks for files that fit, and drops quotation marks.
    let given: String = std::env::args().skip(1).map(|arg| arg + "\u{1f}").collect();
    let done = std::process::Command::new(bash).arg(script).env("NB_GIVEN", given).status();
    std::process::exit(done.unwrap().code().unwrap_or(1));
}

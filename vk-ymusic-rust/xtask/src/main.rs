//! xtask: автоматизация задач разработки (проверки, генерация).
//! Исчерпывающий набор задач добавляется по мере реализации.

use std::process::Command;

fn main() -> anyhow::Result<()> {
    let task = std::env::args().nth(1).unwrap_or_else(|| "help".into());

    match task.as_str() {
        "check" => {
            run("cargo", &["check", "--workspace"])?;
            run("cargo", &["test", "-p", "vk-ymusic-cdk"])?;
        }
        "fmt" => {
            run("cargo", &["fmt", "--all"])?;
        }
        "audit" => {
            run("cargo", &["audit"])?;
        }
        _ => {
            println!(
                "xtask: доступные задачи: check, fmt, audit"
            );
        }
    }

    Ok(())
}

fn run(program: &str, args: &[&str]) -> anyhow::Result<()> {
    let status = Command::new(program).args(args).status()?;
    if !status.success() {
        anyhow::bail!("{program} {args:?} failed with {status}");
    }
    Ok(())
}

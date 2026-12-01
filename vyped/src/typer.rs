use anyhow::{Context, Result, bail};
use libxdo::XDo;
use std::process::Command;
use vype_shared::KeyOp;

/// Sends key operations to the focused window.
///
/// Wayland sessions use `wtype` (virtual-keyboard protocol); libxdo only
/// reaches X11/Xwayland clients.
pub enum Typer {
    Wtype,
    Xdo(XDo),
}

/// True when running under a Wayland compositor, where X11 key capture and
/// typing do not reach native Wayland windows.
pub fn wayland_session() -> bool {
    std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty())
}

impl Typer {
    pub fn detect() -> Result<Self> {
        if wayland_session() {
            let on_path = std::env::var_os("PATH")
                .is_some_and(|p| std::env::split_paths(&p).any(|d| d.join("wtype").is_file()));
            if !on_path {
                bail!("Wayland session needs `wtype` on PATH to type text; install it");
            }
            Ok(Typer::Wtype)
        } else {
            Ok(Typer::Xdo(XDo::new(None)?))
        }
    }

    pub fn name(&self) -> &'static str {
        match self {
            Typer::Wtype => "wtype",
            Typer::Xdo(_) => "libxdo",
        }
    }

    pub fn execute(&self, ops: &[KeyOp]) -> Result<()> {
        match self {
            Typer::Wtype => {
                for args in wtype_commands(ops) {
                    let status = Command::new("wtype")
                        .args(&args)
                        .status()
                        .context("failed to run wtype (is it installed?)")?;
                    if !status.success() {
                        bail!("wtype exited with {status}");
                    }
                }
            }
            Typer::Xdo(xdo) => {
                for op in ops {
                    execute_xdo_op(xdo, op)?;
                }
            }
        }
        Ok(())
    }
}

fn execute_xdo_op(xdo: &XDo, op: &KeyOp) -> Result<()> {
    match op {
        KeyOp::Type(c) => xdo.enter_text(&c.to_string(), 0)?,
        _ => {
            let (key, n) = key_and_count(op);
            for _ in 0..n {
                xdo.send_keysequence(key, 0)?;
            }
        }
    }
    Ok(())
}

/// Keysym name and repeat count for a non-text op.
fn key_and_count(op: &KeyOp) -> (&'static str, usize) {
    match *op {
        KeyOp::Backspace(n) => ("BackSpace", n),
        KeyOp::Delete(n) => ("Delete", n),
        KeyOp::Left(n) => ("Left", n),
        KeyOp::Right(n) => ("Right", n),
        KeyOp::Type(_) => unreachable!("text has no keysym"),
    }
}

/// Builds the argument lists for the fewest `wtype` invocations that apply
/// `ops` in order.
///
/// Text goes after `--` so a leading `-` is typed, not parsed as an option.
/// Everything after `--` is text, so a key op that follows text starts a new
/// invocation.
fn wtype_commands(ops: &[KeyOp]) -> Vec<Vec<String>> {
    let mut commands: Vec<Vec<String>> = Vec::new();
    let mut args: Vec<String> = Vec::new();
    let mut in_text = false;

    for op in ops {
        match op {
            KeyOp::Type(c) => {
                if !in_text {
                    args.push("--".into());
                    args.push(String::new());
                    in_text = true;
                }
                args.last_mut().expect("text arg").push(*c);
            }
            _ => {
                if in_text {
                    commands.push(std::mem::take(&mut args));
                    in_text = false;
                }
                let (key, n) = key_and_count(op);
                for _ in 0..n {
                    args.push("-k".into());
                    args.push(key.into());
                }
            }
        }
    }

    if !args.is_empty() {
        commands.push(args);
    }
    commands
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_ops_run_nothing() {
        assert!(wtype_commands(&[]).is_empty());
    }

    #[test]
    fn text_is_one_argument_after_double_dash() {
        let ops = vype_shared::edit_ops("", "-hi é");
        assert_eq!(wtype_commands(&ops), vec![vec!["--", "-hi é"]]);
    }

    #[test]
    fn backspaces_then_text_share_one_invocation() {
        let ops = vype_shared::edit_ops("hello", "help");
        assert_eq!(
            wtype_commands(&ops),
            vec![vec!["-k", "BackSpace", "-k", "BackSpace", "--", "p"]]
        );
    }

    #[test]
    fn key_after_text_starts_new_invocation() {
        let ops = [
            KeyOp::Delete(1),
            KeyOp::Type('a'),
            KeyOp::Right(2),
            KeyOp::Left(1),
            KeyOp::Type('b'),
        ];
        assert_eq!(
            wtype_commands(&ops),
            vec![
                vec!["-k", "Delete", "--", "a"],
                vec!["-k", "Right", "-k", "Right", "-k", "Left", "--", "b"],
            ]
        );
    }
}

//! The programs of the device. Each one is a function with the environment and the arguments.

mod config;
mod dd;
mod files;
mod find;
mod grep;
mod ip;
mod list;
mod network;
pub(crate) mod processes;
pub(crate) mod regular;
mod sed;
mod sums;
mod system;
mod terminal;
mod text;
mod vmstat;

use crate::builtins::Command;
use crate::io::{Done, Stop};
use crate::run::Env;
pub(crate) use system::now;

pub(crate) fn find(name: &str) -> Option<Command> {
    TABLE.iter().find(|(n, _)| *n == name).map(|(_, command)| *command).or_else(|| crate::android::find(name))
}

/// The names of all programs, for `toybox` and `ls /system/bin`.
fn names() -> impl Iterator<Item = &'static str> {
    TABLE.iter().map(|(name, _)| *name).chain(crate::android::NAMES)
}

const TABLE: &[(&str, Command)] = &[
    ("base64", sums::base64),
    ("basename", text::basename),
    ("cat", text::cat),
    ("chmod", files::chmod),
    ("chown", files::chown),
    ("chgrp", files::chown),
    ("cksum", sums::cksum),
    ("clear", |env, _| env.print("\x1b[2J\x1b[H").map(|()| 0)),
    ("cmp", files::cmp),
    ("cp", files::cp),
    ("cut", text::cut),
    ("date", system::date),
    ("dd", dd::dd),
    ("df", system::df),
    ("diff", files::diff),
    ("dirname", text::dirname),
    ("du", list::du),
    ("egrep", grep::extended),
    ("env", system::env),
    ("expr", text::expr),
    ("fgrep", grep::fixed),
    ("find", find::find),
    ("free", system::free),
    ("getconf", config::getconf),
    ("getenforce", |env, _| env.print("Enforcing\n").map(|()| 0)),
    ("getprop", system::getprop),
    ("grep", grep::grep),
    ("head", text::head),
    ("hostname", |env, _| env.print("localhost\n").map(|()| 0)),
    ("id", system::id),
    ("ifconfig", network::ifconfig),
    ("ip", ip::ip),
    ("kill", processes::kill),
    ("killall", processes::killall),
    ("ln", files::ln),
    ("ls", list::ls),
    ("md5sum", sums::md5),
    ("mkdir", files::mkdir),
    ("mktemp", files::mktemp),
    ("mount", system::mount),
    ("mv", files::mv),
    ("netstat", network::netstat),
    ("nproc", system::nproc),
    ("od", sums::od),
    ("pgrep", processes::pgrep),
    ("pidof", processes::pidof),
    ("pkill", processes::pkill),
    ("printenv", system::printenv),
    ("ps", processes::ps),
    ("readlink", files::readlink),
    ("realpath", files::realpath),
    ("restorecon", |_, _| Ok(0)),
    ("rev", text::rev),
    ("rm", files::rm),
    ("rmdir", files::rmdir),
    ("sed", sed::sed),
    ("seq", text::seq),
    ("setprop", system::setprop),
    ("sha1sum", sums::sha1),
    ("sha256sum", sums::sha256),
    ("sha512sum", sums::sha512),
    ("sleep", system::sleep),
    ("sort", text::sort),
    ("split", files::split),
    ("stat", list::stat),
    ("strings", text::strings),
    ("stty", terminal::stty),
    ("sync", |_, _| Ok(0)),
    ("tac", text::tac),
    ("tail", text::tail),
    ("tee", text::tee),
    ("time", system::time),
    ("timeout", system::timeout),
    ("top", system::top),
    ("touch", files::touch),
    ("toybox", system::toybox),
    ("toolbox", system::toybox),
    ("tr", text::tr),
    ("truncate", files::truncate),
    ("tty", terminal::tty),
    ("uname", system::uname),
    ("uniq", text::uniq),
    ("unlink", files::rm),
    ("uptime", system::uptime),
    ("vmstat", vmstat::vmstat),
    ("wc", text::wc),
    ("whoami", |env, _| env.print(format!("{}\n", env.user.name)).map(|()| 0)),
    ("xargs", system::xargs),
    ("xxd", sums::xxd),
    ("yes", text::yes),
];

/// Runs `each` for every named file, or for the input if there is none. Files that cannot be read are reported.
fn each_input(
    env: &Env,
    command: &str,
    files: &[String],
    mut each: impl FnMut(&str, crate::io::Input) -> Result<(), Stop>,
) -> Done {
    let mut code = 0;
    if files.is_empty() {
        each("-", env.io.input.clone())?;
    }
    for file in files {
        env.check()?;
        match env.open(file) {
            Ok(input) => each(file, input)?,
            Err(e) => code = env.fail(1, format!("{command}: {file}: {}", e.message()))?,
        }
    }
    Ok(code)
}

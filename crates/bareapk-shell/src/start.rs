//! The ways to start a command.

use bareapk_os::act_as;

use crate::io::{Done, Io, Stop};
use crate::run::{self, Env};
use crate::terminal::{self, Screen};
use crate::{Shell, Streams};

impl Shell {
    /// Runs a command line and gives its exit code.
    pub fn run(&self, command: &str, streams: Streams) -> i32 {
        let mut env = self.env(&streams);
        act_as(self.user.actor(), || code(env.run_text(command)))
    }

    /// Runs a program with arguments that are not taken apart, as `exec` does.
    pub fn exec(
        &self,
        arguments: &[String],
        folder: Option<&str>,
        values: &[(String, String)],
        streams: Streams,
    ) -> i32 {
        let mut env = self.env(&streams);
        for (name, value) in values {
            env.export(name, value);
        }
        if let Some(folder) = folder {
            env.folder = folder.to_owned();
        }
        act_as(self.user.actor(), || code(env.run_words(arguments)))
    }

    /// The path of a program with this name, or this path when there is one.
    pub fn find(&self, program: &str) -> Option<String> {
        run::find_program(&self.device.os(), program)
    }

    /// Reads commands from the input until it ends or `exit` comes.
    pub fn interact(&self, streams: Streams) -> i32 {
        let mut env = self.env(&streams);
        act_as(self.user.actor(), || match streams.terminal {
            Some(size) => terminal::interact(&mut env, Screen::Far(size)),
            None => {
                let done = env.follow_input();
                code(done)
            }
        })
    }

    fn env(&self, streams: &Streams) -> Env {
        let io =
            Io { input: streams.input.clone(), output: streams.output.clone(), error: streams.error.clone() };
        let mut env = Env::new(self.device.clone(), self.user.clone(), io, streams.stop.clone());
        env.process = streams.process;
        env
    }
}

/// The exit code that others see.
pub(crate) fn code(done: Done) -> i32 {
    match done {
        Ok(code) | Err(Stop::Exit(code) | Stop::Return(code)) => code,
        // 128 and the number of `SIGPIPE`.
        Err(Stop::Closed) => 141,
        Err(Stop::Break(_) | Stop::Continue(_)) => 0,
    }
}

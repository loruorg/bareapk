//! Programs of Java that a shell starts with `app_process`, each in a process of its own.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use bareapk_os::{Child, Os};
use bareapk_shell::JavaProgram;

use super::{Kind, NO_MAIN, Process, Processes, can_split, user_for};
use crate::session::Session;

impl Processes {
    /// Starts a program of Java as a child of `parent`, which waits for its end, and gives its number.
    pub fn run(&self, program: JavaProgram, parent: &Arc<Os>) -> Result<i32, String> {
        const GONE: &str = "the device has ended";
        let first = self.first.get().filter(|_| !self.is_over.load(Ordering::Relaxed)).ok_or(GONE)?;
        let session = first.session.upgrade().ok_or(GONE)?;
        if let Some(abi) = session.app.abi.as_deref().filter(|abi| !abi.contains("64")) {
            let package = session.app.package();
            return Err(format!(
                "a program of Java cannot run beside {package}, because that app has 32-bit machine code ({abi}). \
                 Start the program beside an app with 64-bit machine code or with none"
            ));
        }
        if !can_split(&session) {
            return Err("a program of Java cannot run beside an app on a web page".to_owned());
        }
        self.expect_others();
        let (name, owner) = (program.process.clone(), session.app.clone());
        let kind = Kind::Program { program: Box::new(program), parent: parent.clone() };
        let new = Arc::new(self.new_process(name, owner, kind, None));
        self.others.lock().push(new.clone());
        new.start(&session).inspect_err(|_| self.forget(&new))?;
        new.pid.get().copied().ok_or_else(|| NO_MAIN.to_owned())
    }
}

impl Process {
    /// What its kernel begins with.
    pub(super) fn child(&self, first: &Session) -> Child {
        let Some(program) = self.program() else {
            return Child {
                command_line: vec![self.name.clone()],
                environment: first.os.environment().to_vec(),
                folder: "/".into(),
                files: vec![0, 1, 2],
                is_beside: true,
                joins: None,
                user: user_for(&self.owner, &self.name),
            };
        };
        let command = &program.command;
        let mut command_line = command.arguments.clone();
        if let Some(own) = command_line.first_mut() {
            own.clone_from(&self.name);
        }
        Child {
            command_line,
            environment: command.environment.clone(),
            folder: command.folder.clone(),
            files: command.files.to_vec(),
            is_beside: false,
            joins: command.joins,
            user: command.user,
        }
    }
}

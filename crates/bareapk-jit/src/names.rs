//! Which classes, fields and strings code can have as numbers inside.
//!
//! Code for one session can name all that the session has. The file with the code of an app is used by other sessions. They
//! have the start image of the platform and the linked classes of the app at the same places, but not the objects of the app,
//! and not what a session makes for itself, such as classes of arrays. A session also connects the classes of the app one
//! after the other. So the code of such a file finds objects through their classes, and it comes with a list of the classes
//! that must be there before anybody runs it.

use std::cell::RefCell;
use std::collections::BTreeSet;

use bareapk_vm::compiled::{FieldPlace, Source, TypeFacts, facts};
use bareapk_vm::{Class, Method, Vm};

pub struct Names<'a> {
    vm: &'a Vm,
    /// The code is for other sessions too.
    is_kept: bool,
    /// Classes of the app that the code names.
    used: RefCell<BTreeSet<u32>>,
}

/// Where code finds a string.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Text {
    Known(u32),
    /// In a word at this place, which is zero until somebody has made the string.
    At(u32),
    Unknown,
}

impl<'a> Names<'a> {
    pub fn new(vm: &'a Vm, is_kept: bool) -> Names<'a> {
        Names { vm, is_kept, used: RefCell::default() }
    }

    /// The numbers of the classes that must be there before the code runs, in order.
    pub fn used(&self) -> Vec<u32> {
        self.used.borrow().iter().copied().collect()
    }

    /// True if code can name a class. From then on it depends on the class.
    pub fn may_use(&self, class: &Class) -> bool {
        if !self.is_kept || self.vm.is_in_start_image(class) {
            return true;
        }
        let is_same = class.is_from_file();
        if is_same {
            self.used.borrow_mut().insert(class.number());
        }
        is_same
    }

    /// True if the `Class` object, with the static fields, is at the same place in all sessions that run the code.
    pub fn has_fixed_object(&self, class: &Class) -> bool {
        !self.is_kept || self.vm.is_in_start_image(class)
    }

    fn is_started(&self, class: &Class) -> bool {
        if self.is_kept { self.vm.is_started_in_image(class) } else { class.is_initialized() }
    }

    pub fn class(&self, source: &Source, index: u32) -> Option<&'static Class> {
        source.class(index).filter(|c| self.may_use(c))
    }

    pub fn facts(&self, class: &Class) -> TypeFacts {
        let about = facts(class);
        // Whoever looks at the class when the code runs finds the rest.
        if self.is_started(class) { about } else { TypeFacts { ready: false, quick_size: 0, ..about } }
    }

    pub fn method(&self, method: &'static Method) -> Option<&'static Method> {
        self.may_use(method.class()).then_some(method)
    }

    /// The class whose static initializer must run before a call of the method.
    pub fn needs_start(&self, method: &Method) -> Option<u32> {
        (method.is_static() && !self.is_started(method.class())).then(|| method.class().number())
    }

    pub fn field(&self, source: &Source, index: u32, is_static: bool, write: bool) -> Option<FieldPlace> {
        let field = source.field(index, is_static, write).filter(|f| self.may_use(f.class))?;
        let start = (is_static && !self.is_started(field.class)).then(|| field.class.number());
        Some(FieldPlace { start, ..field })
    }

    pub fn string(&self, source: &Source, index: u32) -> Text {
        if self.is_kept {
            return source.string_place(index).map_or(Text::Unknown, Text::At);
        }
        source.string(index).map_or(Text::Unknown, Text::Known)
    }
}

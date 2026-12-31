//! What happens between the first class and `main`.

use std::sync::atomic::Ordering::Relaxed;

use crate::object::Ref;
use crate::{Env, Thrown};

pub(crate) fn run(env: &Env) -> Result<(), Thrown> {
    let vm = env.vm().clone();
    let known = vm.known();
    // `Thread.currentThread` must work while the first static initializers run.
    let thread = env.alloc_words(known.thread.object_size).ok_or_else(|| env.throw_no_memory(0))?;
    let thread = Ref::from_offset(thread);
    env.store_at(thread, crate::object::CLASS_WORD, known.thread.id as i32, Relaxed);
    env.peer.set(thread);
    env.initialize(known.thread_group)?;
    let group: Ref = env.static_field("java/lang/ThreadGroup", "mainThreadGroup")?;
    env.initialize(known.thread)?;
    let init = env.method(known.thread, "<init>", "(Ljava/lang/ThreadGroup;Ljava/lang/String;IZ)V")?;
    let name = env.new_string("main")?;
    env.invoke::<()>(init, thread, (group, name, 5, false))?;
    env.store_at(thread, known.thread_peer, i64::from(env.tid()), Relaxed);
    env.join_group(group, thread)?;
    for class in ["java/lang/System", "java/lang/ref/FinalizerReference", "libcore/util/EmptyArray"] {
        env.initialize(env.find_class_static(class)?)?;
    }
    if vm.has_start_image() {
        for name in crate::image::AGAIN {
            let class = env.find_class_static(name)?;
            if let Some(m) = class.find_own_method("<clinit>", "()V").filter(|_| class.is_initialized()) {
                env.invoke_raw(m, &[])?;
            }
        }
    }
    vm.index_boot_path();
    Ok(())
}

//! Compute shaders: groups of invocations that share memory and wait for each other.

use super::bind::{Bound, Locks};
use super::pool::Pool;
use super::shader::code::{Lanes, SHARED, TRUE, input, output};
use super::shader::frame::Part;
use super::shader::{Machine, Shader};
use crate::device::Dispatch;

/// Four invocations of a group.
struct Four {
    inputs: Box<[Lanes; input::COUNT]>,
    memory: Vec<Lanes>,
    machine: Machine,
}

pub fn dispatch(pool: &Pool, d: &Dispatch<'_>, shader: &Shader) {
    let mut locks = Locks::default();
    let bound = Bound::new(&mut locks, &d.resources, &[shader], None);
    let count = d.groups.iter().map(|g| *g as usize).product();
    let size: u32 = shader.code.local_size.iter().product();
    shader.expect(count as u64 * u64::from(size.div_ceil(4)));
    // Nobody knows what a group costs.
    pool.run(count, usize::MAX, &|i| {
        let (x, y) = (d.groups[0] as usize, d.groups[1] as usize);
        group(&bound, shader, d.groups, [i % x, i / x % y, i / x / y].map(|v| v as u32));
    });
}

fn group(bound: &Bound<'_>, shader: &Shader, groups: [u32; 3], own: [u32; 3]) {
    let size = shader.code.local_size;
    let count = size[0] * size[1] * size[2];
    let mut shared = vec![0u32; shader.code.shared as usize / 4];
    let mut parts = bound.parts.clone();
    parts[SHARED as usize] = Part { at: shared.as_mut_ptr().cast(), len: shared.len() as u64 * 4 };
    let mut all: Vec<Four> = (0..count.div_ceil(4))
        .map(|four| {
            let mut inputs = Box::new([[0; 4]; input::COUNT]);
            let number = |i: u32| four * 4 + i;
            let local = |c: usize, n: u32| [n % size[0], n / size[0] % size[1], n / size[0] / size[1]][c];
            let lanes = |f: &dyn Fn(u32) -> u32| [0, 1, 2, 3].map(|i| f(number(i).min(count - 1)));
            for c in 0..3 {
                inputs[input::GROUPS as usize + c] = [groups[c]; 4];
                inputs[input::GROUP as usize + c] = [own[c]; 4];
                inputs[input::LOCAL as usize + c] = lanes(&|n| local(c, n));
                inputs[input::GLOBAL as usize + c] = lanes(&|n| own[c] * size[c] + local(c, n));
            }
            inputs[input::LOCAL_INDEX as usize] = lanes(&|n| n);
            inputs[input::LIVE as usize] = [0, 1, 2, 3].map(|i| if number(i) < count { TRUE } else { 0 });
            let mut machine = Machine::default();
            let memory = vec![[0; 4]; shader.prepare(&mut machine)];
            Four { inputs, memory, machine }
        })
        .collect();
    let mut outputs = Box::new([[0; 4]; output::COUNT]);
    let mut from = 0;
    loop {
        // All of the group come to the same barrier, because it stands outside of every branch.
        let mut next = 0;
        for four in &mut all {
            let (inputs, memory) = (four.inputs.as_ptr(), four.memory.as_mut_ptr());
            let mut frame = bound.frame(shader, inputs, outputs.as_mut_ptr(), memory);
            frame.buffers = parts.as_ptr();
            // SAFETY: the frame has the sizes that the shader says, and the parts of uniforms were made long enough.
            next = unsafe { shader.run(&mut four.machine, &frame, from) };
        }
        from = next;
        if from == 0 {
            all.iter().for_each(|f| shader.count(&f.machine));
            return;
        }
    }
}

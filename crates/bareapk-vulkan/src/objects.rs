//! The objects of an app. The rules of Vulkan want them gone before their device. An app that was killed leaves them, and some
//! drivers keep the memory of each one that is left.

use std::collections::HashMap;

use parking_lot::Mutex;

use crate::functions::Function;

/// The place of a function in the list of those that end an object.
pub type Ending = usize;

#[derive(Default)]
pub struct Objects {
    /// The functions that end an object, each with the kind of the object.
    endings: Mutex<Vec<(String, Function)>>,
    known: Mutex<Known>,
}

/// A device, what ends the object, and the object itself. Objects of two kinds can have the same number.
type Key = (u64, Ending, u64);

#[derive(Default)]
struct Known {
    last: u64,
    /// The place in the order of all objects, and how often the driver has given this one. It can give the same one for two that
    /// are alike.
    all: HashMap<Key, (u64, u32)>,
}

/// The function that ends what a function makes.
pub fn ending_of(name: &str) -> Option<String> {
    Some(match name {
        "vkAllocateMemory" => "vkFreeMemory".into(),
        "vkCreateShadersEXT" => "vkDestroyShaderEXT".into(),
        "vkCreateRenderPass2" | "vkCreateRenderPass2KHR" => "vkDestroyRenderPass".into(),
        _ if makes_list(name) => "vkDestroyPipeline".into(),
        _ => format!("vkDestroy{}", name.strip_prefix("vkCreate")?),
    })
}

/// Whether a function makes many objects at once. The number of them is two places before `pAllocator`.
pub fn makes_list(name: &str) -> bool {
    name.starts_with("vkCreate") && (name.contains("Pipelines") || name == "vkCreateShadersEXT")
}

/// The kind of object that a function ends. A function that came into Vulkan from an extension has a second name, and an app can
/// use one of each.
fn kind_of(ending: &str) -> &str {
    match ending {
        "vkDestroyDescriptorUpdateTemplateKHR"
        | "vkDestroySamplerYcbcrConversionKHR"
        | "vkDestroyPrivateDataSlotEXT" => &ending[..ending.len() - 3],
        _ => ending,
    }
}

/// Whether a function ends an object of a device.
pub fn is_ending(name: &str) -> bool {
    name == "vkFreeMemory" || name.starts_with("vkDestroy")
}

impl Objects {
    pub fn ending(&self, name: &str) -> Option<Ending> {
        self.endings.lock().iter().position(|(kind, _)| kind == kind_of(name))
    }

    /// Keeps a function that ends objects.
    pub fn add_ending(&self, name: &str, function: Function) {
        let mut all = self.endings.lock();
        if !all.iter().any(|(kind, _)| kind == kind_of(name)) {
            all.push((kind_of(name).to_owned(), function));
        }
    }

    pub fn made(&self, device: u64, ending: Ending, object: u64) {
        if object == 0 {
            return;
        }
        let mut known = self.known.lock();
        known.last += 1;
        let last = known.last;
        let (place, count) = known.all.entry((device, ending, object)).or_default();
        *place = last;
        *count += 1;
    }

    pub fn ended(&self, device: u64, ending: Ending, object: u64) {
        let mut known = self.known.lock();
        let key = (device, ending, object);
        let Some((_, count)) = known.all.get_mut(&key) else { return };
        *count -= 1;
        if *count == 0 {
            known.all.remove(&key);
        }
    }

    /// Takes what a device still has, the newest first, because an object can need an older one. Each comes with what ends it.
    pub fn take(&self, device: u64) -> Vec<(Function, u64)> {
        let mut all: Vec<_> = self.known.lock().all.extract_if(|key, _| key.0 == device).collect();
        all.sort_by_key(|(_, (place, _))| std::cmp::Reverse(*place));
        let endings = self.endings.lock();
        let each = |((_, ending, object), (_, count)): (Key, (u64, u32))| {
            std::iter::repeat_n((endings[ending].1, object), count as usize)
        };
        all.into_iter().flat_map(each).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_object_has_its_end() {
        let ends = [
            ("vkAllocateMemory", "vkFreeMemory"),
            ("vkCreateBuffer", "vkDestroyBuffer"),
            ("vkCreateGraphicsPipelines", "vkDestroyPipeline"),
            ("vkCreateRayTracingPipelinesKHR", "vkDestroyPipeline"),
            ("vkCreateRenderPass2KHR", "vkDestroyRenderPass"),
            ("vkCreatePipelineLayout", "vkDestroyPipelineLayout"),
            ("vkCreatePipelineCache", "vkDestroyPipelineCache"),
            ("vkCreateShadersEXT", "vkDestroyShaderEXT"),
            ("vkCreateShaderModule", "vkDestroyShaderModule"),
        ];
        ends.into_iter().for_each(|(name, end)| assert_eq!(ending_of(name).as_deref(), Some(end), "{name}"));
        // These go with their pool.
        assert_eq!(ending_of("vkAllocateDescriptorSets"), None);
        assert_eq!(
            kind_of("vkDestroySamplerYcbcrConversionKHR"),
            kind_of(&ending_of("vkCreateSamplerYcbcrConversion").unwrap())
        );
        assert!(
            is_ending("vkDestroyFence") && is_ending("vkFreeMemory") && !is_ending("vkFreeCommandBuffers")
        );
    }

    #[test]
    fn what_is_left_comes_back_the_newest_first() {
        let objects = Objects::default();
        for name in ["vkDestroyBuffer", "vkFreeMemory"] {
            objects.add_ending(name, Function::none());
        }
        let (buffer, memory) =
            (objects.ending("vkDestroyBuffer").unwrap(), objects.ending("vkFreeMemory").unwrap());
        objects.made(1, memory, 7);
        objects.made(1, buffer, 7);
        objects.made(2, buffer, 7);
        objects.made(1, buffer, 8);
        // A driver can give the same object twice, and nothing when it fails.
        objects.made(1, buffer, 9);
        objects.made(1, buffer, 9);
        objects.made(1, buffer, 0);
        objects.ended(1, buffer, 9);
        objects.ended(1, buffer, 8);
        objects.ended(1, memory, 8);
        let of = |device| objects.take(device).iter().map(|(_, object)| *object).collect::<Vec<_>>();
        assert_eq!(of(1), [9, 7, 7]);
        assert_eq!(of(1), [0; 0]);
        assert_eq!(of(2), [7]);
    }
}

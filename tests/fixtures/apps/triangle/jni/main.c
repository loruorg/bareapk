// Draws a triangle with Vulkan. It says what it finds, so that a test can compare it.

#define VK_USE_PLATFORM_ANDROID_KHR
#include <android/log.h>
#include <android_native_app_glue.h>
#include <string.h>
#include <vulkan/vulkan.h>

#define LOG(...) __android_log_print(ANDROID_LOG_INFO, "Triangle", __VA_ARGS__)
#define MOST 8
#define FRAMES 5

static const uint32_t VERTEX[] =
#include "triangle.vert.inc"
    ;
static const uint32_t FRAGMENT[] =
#include "triangle.frag.inc"
    ;

static struct {
    VkInstance instance;
    VkPhysicalDevice card;
    VkDevice device;
    VkQueue queue;
    uint32_t family;
    VkCommandPool pool;
    VkCommandBuffer commands;
    VkFence done;
    VkSemaphore taken, drawn;
    VkBuffer corners;
    VkDeviceMemory corners_memory;
    VkRenderPass pass;
    VkPipelineLayout layout;
    VkSurfaceKHR surface;
    VkSwapchainKHR swapchain;
    VkPipeline pipeline;
    VkExtent2D size;
    VkImageView views[MOST];
    VkFramebuffer frames[MOST];
    uint32_t count;
    PFN_vkAcquireNextImageKHR acquire;
    PFN_vkQueuePresentKHR present;
} v;

static VkBool32 is_good(VkResult result, const char* what) {
    if (result != VK_SUCCESS) LOG("%s: %d", what, result);
    return result == VK_SUCCESS;
}
#define TRY(call) \
    if (!is_good(call, #call)) return VK_FALSE

static VkBool32 has(const VkExtensionProperties* all, uint32_t count, const char* name) {
    for (uint32_t i = 0; i < count; i++) {
        if (strcmp(all[i].extensionName, name) == 0) return VK_TRUE;
    }
    return VK_FALSE;
}

static VkBool32 open_card(void) {
    static VkExtensionProperties all[512];
    uint32_t count = 512;
    TRY(vkEnumerateInstanceExtensionProperties(NULL, &count, all));
    LOG("surfaces %u %u, of other systems %u", has(all, count, "VK_KHR_surface"), has(all, count, "VK_KHR_android_surface"),
        has(all, count, "VK_KHR_xcb_surface") + has(all, count, "VK_KHR_win32_surface"));
    const char* names[] = {"VK_KHR_surface", "VK_KHR_android_surface"};
    VkApplicationInfo app = {VK_STRUCTURE_TYPE_APPLICATION_INFO, .pApplicationName = "Triangle", .apiVersion = VK_API_VERSION_1_0};
    VkInstanceCreateInfo info = {VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO, .pApplicationInfo = &app, .enabledExtensionCount = 2,
        .ppEnabledExtensionNames = names};
    TRY(vkCreateInstance(&info, NULL, &v.instance));
    count = 0;
    TRY(vkEnumeratePhysicalDevices(v.instance, &count, NULL));
    if (count == 0) {
        LOG("no card");
        return VK_FALSE;
    }
    count = 1;
    VkResult first = vkEnumeratePhysicalDevices(v.instance, &count, &v.card);
    LOG("card %u %u", count, first == VK_SUCCESS || first == VK_INCOMPLETE);
    VkPhysicalDeviceProperties own;
    vkGetPhysicalDeviceProperties(v.card, &own);
    __android_log_print(ANDROID_LOG_INFO, "Card", "%s %x %x %u.%u", own.deviceName, own.vendorID, own.deviceID,
        VK_API_VERSION_MAJOR(own.apiVersion), VK_API_VERSION_MINOR(own.apiVersion));
    count = 512;
    TRY(vkEnumerateDeviceExtensionProperties(v.card, NULL, &count, all));
    LOG("swapchains %u", has(all, count, "VK_KHR_swapchain"));
    VkQueueFamilyProperties families[16];
    count = 16;
    vkGetPhysicalDeviceQueueFamilyProperties(v.card, &count, families);
    while (v.family < count && !(families[v.family].queueFlags & VK_QUEUE_GRAPHICS_BIT)) v.family++;
    float priority = 1;
    VkDeviceQueueCreateInfo queue = {VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO, .queueFamilyIndex = v.family, .queueCount = 1,
        .pQueuePriorities = &priority};
    const char* name = "VK_KHR_swapchain";
    VkDeviceCreateInfo device = {VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO, .queueCreateInfoCount = 1, .pQueueCreateInfos = &queue,
        .enabledExtensionCount = 1, .ppEnabledExtensionNames = &name};
    TRY(vkCreateDevice(v.card, &device, NULL, &v.device));
    vkGetDeviceQueue(v.device, v.family, 0, &v.queue);
    v.acquire = (PFN_vkAcquireNextImageKHR)vkGetDeviceProcAddr(v.device, "vkAcquireNextImageKHR");
    v.present = (PFN_vkQueuePresentKHR)vkGetInstanceProcAddr(v.instance, "vkQueuePresentKHR");
    LOG("functions %d %d, unknown %d", v.acquire != NULL, v.present != NULL,
        vkGetInstanceProcAddr(v.instance, "vkNoSuchThing") != NULL);
    return VK_TRUE;
}

static VkBool32 make_buffer(VkDeviceSize size, VkBufferUsageFlags usage, VkBuffer* buffer, VkDeviceMemory* memory, void** bytes) {
    VkBufferCreateInfo info = {VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO, .size = size, .usage = usage};
    TRY(vkCreateBuffer(v.device, &info, NULL, buffer));
    VkMemoryRequirements needs;
    vkGetBufferMemoryRequirements(v.device, *buffer, &needs);
    VkPhysicalDeviceMemoryProperties kinds;
    vkGetPhysicalDeviceMemoryProperties(v.card, &kinds);
    VkMemoryPropertyFlags wish = VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT;
    uint32_t kind = 0;
    while (!(needs.memoryTypeBits >> kind & 1) || (kinds.memoryTypes[kind].propertyFlags & wish) != wish) kind++;
    VkMemoryAllocateInfo room = {VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, .allocationSize = needs.size, .memoryTypeIndex = kind};
    TRY(vkAllocateMemory(v.device, &room, NULL, memory));
    TRY(vkBindBufferMemory(v.device, *buffer, *memory, 0));
    TRY(vkMapMemory(v.device, *memory, 0, VK_WHOLE_SIZE, 0, bytes));
    return VK_TRUE;
}

static VkBool32 begin(void) {
    VkCommandBufferBeginInfo info = {VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO,
        .flags = VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT};
    TRY(vkBeginCommandBuffer(v.commands, &info));
    return VK_TRUE;
}

static VkBool32 fill_buffer(void) {
    VkCommandPoolCreateInfo pool = {VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO,
        .flags = VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT, .queueFamilyIndex = v.family};
    TRY(vkCreateCommandPool(v.device, &pool, NULL, &v.pool));
    VkCommandBufferAllocateInfo buffers = {VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO, .commandPool = v.pool,
        .level = VK_COMMAND_BUFFER_LEVEL_PRIMARY, .commandBufferCount = 1};
    TRY(vkAllocateCommandBuffers(v.device, &buffers, &v.commands));
    VkFenceCreateInfo fence = {VK_STRUCTURE_TYPE_FENCE_CREATE_INFO};
    TRY(vkCreateFence(v.device, &fence, NULL, &v.done));
    VkBuffer buffer;
    VkDeviceMemory memory;
    void* bytes;
    if (!make_buffer(64, VK_BUFFER_USAGE_TRANSFER_DST_BIT, &buffer, &memory, &bytes)) return VK_FALSE;
    memset(bytes, 0, 64);
    if (!begin()) return VK_FALSE;
    vkCmdFillBuffer(v.commands, buffer, 4, 8, 0x12345678);
    // One of the few functions with more than eight arguments.
    VkMemoryBarrier seen = {VK_STRUCTURE_TYPE_MEMORY_BARRIER, .srcAccessMask = VK_ACCESS_TRANSFER_WRITE_BIT,
        .dstAccessMask = VK_ACCESS_HOST_READ_BIT};
    vkCmdPipelineBarrier(v.commands, VK_PIPELINE_STAGE_TRANSFER_BIT, VK_PIPELINE_STAGE_HOST_BIT, 0, 1, &seen, 0, NULL, 0, NULL);
    TRY(vkEndCommandBuffer(v.commands));
    VkSubmitInfo submit = {VK_STRUCTURE_TYPE_SUBMIT_INFO, .commandBufferCount = 1, .pCommandBuffers = &v.commands};
    TRY(vkQueueSubmit(v.queue, 1, &submit, v.done));
    TRY(vkWaitForFences(v.device, 1, &v.done, VK_TRUE, UINT64_MAX));
    const uint32_t* words = bytes;
    LOG("filled %x %x %x %x", words[0], words[1], words[2], words[3]);
    vkDestroyBuffer(v.device, buffer, NULL);
    vkFreeMemory(v.device, memory, NULL);
    return VK_TRUE;
}

static VkBool32 make_objects(void) {
    VkSemaphoreCreateInfo semaphore = {VK_STRUCTURE_TYPE_SEMAPHORE_CREATE_INFO};
    TRY(vkCreateSemaphore(v.device, &semaphore, NULL, &v.taken));
    TRY(vkCreateSemaphore(v.device, &semaphore, NULL, &v.drawn));
    void* bytes;
    if (!make_buffer(24, VK_BUFFER_USAGE_VERTEX_BUFFER_BIT, &v.corners, &v.corners_memory, &bytes)) return VK_FALSE;
    memcpy(bytes, (float[]){0, -1, 1, 1, -1, 1}, 24);
    VkAttachmentDescription picture = {.format = VK_FORMAT_R8G8B8A8_UNORM, .samples = 1, .loadOp = VK_ATTACHMENT_LOAD_OP_CLEAR,
        .storeOp = VK_ATTACHMENT_STORE_OP_STORE, .finalLayout = VK_IMAGE_LAYOUT_PRESENT_SRC_KHR};
    VkAttachmentReference color = {0, VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL};
    VkSubpassDescription part = {.colorAttachmentCount = 1, .pColorAttachments = &color};
    VkSubpassDependency after = {VK_SUBPASS_EXTERNAL, 0, VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT,
        VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT, 0, VK_ACCESS_COLOR_ATTACHMENT_WRITE_BIT, 0};
    VkRenderPassCreateInfo pass = {VK_STRUCTURE_TYPE_RENDER_PASS_CREATE_INFO, .attachmentCount = 1, .pAttachments = &picture,
        .subpassCount = 1, .pSubpasses = &part, .dependencyCount = 1, .pDependencies = &after};
    TRY(vkCreateRenderPass(v.device, &pass, NULL, &v.pass));
    VkPushConstantRange constants = {VK_SHADER_STAGE_VERTEX_BIT, 0, 24};
    VkPipelineLayoutCreateInfo layout = {VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO, .pushConstantRangeCount = 1,
        .pPushConstantRanges = &constants};
    TRY(vkCreatePipelineLayout(v.device, &layout, NULL, &v.layout));

    VkShaderModuleCreateInfo code[2] = {
        {VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO, .codeSize = sizeof VERTEX, .pCode = VERTEX},
        {VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO, .codeSize = sizeof FRAGMENT, .pCode = FRAGMENT}};
    VkPipelineShaderStageCreateInfo stages[2] = {
        {VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO, .stage = VK_SHADER_STAGE_VERTEX_BIT, .pName = "main"},
        {VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO, .stage = VK_SHADER_STAGE_FRAGMENT_BIT, .pName = "main"}};
    for (int i = 0; i < 2; i++) TRY(vkCreateShaderModule(v.device, &code[i], NULL, &stages[i].module));
    VkVertexInputBindingDescription binding = {0, 8, VK_VERTEX_INPUT_RATE_VERTEX};
    VkVertexInputAttributeDescription place = {0, 0, VK_FORMAT_R32G32_SFLOAT, 0};
    VkPipelineVertexInputStateCreateInfo input = {VK_STRUCTURE_TYPE_PIPELINE_VERTEX_INPUT_STATE_CREATE_INFO,
        .vertexBindingDescriptionCount = 1, .pVertexBindingDescriptions = &binding, .vertexAttributeDescriptionCount = 1,
        .pVertexAttributeDescriptions = &place};
    VkPipelineInputAssemblyStateCreateInfo shape = {VK_STRUCTURE_TYPE_PIPELINE_INPUT_ASSEMBLY_STATE_CREATE_INFO,
        .topology = VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST};
    VkPipelineViewportStateCreateInfo viewport = {VK_STRUCTURE_TYPE_PIPELINE_VIEWPORT_STATE_CREATE_INFO, .viewportCount = 1,
        .scissorCount = 1};
    VkPipelineRasterizationStateCreateInfo raster = {VK_STRUCTURE_TYPE_PIPELINE_RASTERIZATION_STATE_CREATE_INFO};
    VkPipelineMultisampleStateCreateInfo samples = {VK_STRUCTURE_TYPE_PIPELINE_MULTISAMPLE_STATE_CREATE_INFO,
        .rasterizationSamples = 1};
    VkPipelineColorBlendAttachmentState all = {.colorWriteMask = 15};
    VkPipelineColorBlendStateCreateInfo blend = {VK_STRUCTURE_TYPE_PIPELINE_COLOR_BLEND_STATE_CREATE_INFO, .attachmentCount = 1,
        .pAttachments = &all};
    VkDynamicState states[] = {VK_DYNAMIC_STATE_VIEWPORT, VK_DYNAMIC_STATE_SCISSOR, VK_DYNAMIC_STATE_LINE_WIDTH};
    VkPipelineDynamicStateCreateInfo later = {VK_STRUCTURE_TYPE_PIPELINE_DYNAMIC_STATE_CREATE_INFO, .dynamicStateCount = 3,
        .pDynamicStates = states};
    VkGraphicsPipelineCreateInfo pipeline = {VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO, .stageCount = 2, .pStages = stages,
        .pVertexInputState = &input, .pInputAssemblyState = &shape, .pViewportState = &viewport, .pRasterizationState = &raster,
        .pMultisampleState = &samples, .pColorBlendState = &blend, .pDynamicState = &later, .layout = v.layout,
        .renderPass = v.pass};
    TRY(vkCreateGraphicsPipelines(v.device, VK_NULL_HANDLE, 1, &pipeline, NULL, &v.pipeline));
    for (int i = 0; i < 2; i++) vkDestroyShaderModule(v.device, stages[i].module, NULL);
    return VK_TRUE;
}

static void end_pictures(void) {
    vkDeviceWaitIdle(v.device);
    for (uint32_t i = 0; i < v.count; i++) {
        vkDestroyFramebuffer(v.device, v.frames[i], NULL);
        vkDestroyImageView(v.device, v.views[i], NULL);
    }
    v.count = 0;
}

static VkBool32 make_swapchain(void) {
    VkBool32 can_show = VK_FALSE;
    TRY(vkGetPhysicalDeviceSurfaceSupportKHR(v.card, v.family, v.surface, &can_show));
    VkSurfaceCapabilitiesKHR can;
    TRY(vkGetPhysicalDeviceSurfaceCapabilitiesKHR(v.card, v.surface, &can));
    VkSurfaceFormatKHR formats[32];
    uint32_t count = 32;
    TRY(vkGetPhysicalDeviceSurfaceFormatsKHR(v.card, v.surface, &count, formats));
    LOG("surface %ux%u shows %u, format %d", can.currentExtent.width, can.currentExtent.height, can_show, formats[0].format);
    end_pictures();
    v.size = can.currentExtent;
    VkSwapchainKHR old = v.swapchain;
    VkSwapchainCreateInfoKHR info = {VK_STRUCTURE_TYPE_SWAPCHAIN_CREATE_INFO_KHR, .surface = v.surface, .minImageCount = 3,
        .imageFormat = VK_FORMAT_R8G8B8A8_UNORM, .imageExtent = v.size, .imageArrayLayers = 1,
        .imageUsage = VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT, .preTransform = can.currentTransform,
        .compositeAlpha = VK_COMPOSITE_ALPHA_INHERIT_BIT_KHR, .presentMode = VK_PRESENT_MODE_FIFO_KHR, .oldSwapchain = old};
    TRY(vkCreateSwapchainKHR(v.device, &info, NULL, &v.swapchain));
    vkDestroySwapchainKHR(v.device, old, NULL);
    VkImage images[MOST];
    v.count = MOST;
    TRY(vkGetSwapchainImagesKHR(v.device, v.swapchain, &v.count, images));
    LOG("enough pictures %d", v.count >= 3);
    for (uint32_t i = 0; i < v.count; i++) {
        VkImageViewCreateInfo view = {VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO, .image = images[i],
            .viewType = VK_IMAGE_VIEW_TYPE_2D, .format = VK_FORMAT_R8G8B8A8_UNORM,
            .subresourceRange = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1}};
        TRY(vkCreateImageView(v.device, &view, NULL, &v.views[i]));
        VkFramebufferCreateInfo frame = {VK_STRUCTURE_TYPE_FRAMEBUFFER_CREATE_INFO, .renderPass = v.pass, .attachmentCount = 1,
            .pAttachments = &v.views[i], .width = v.size.width, .height = v.size.height, .layers = 1};
        TRY(vkCreateFramebuffer(v.device, &frame, NULL, &v.frames[i]));
    }
    return VK_TRUE;
}

// The last frame is a green triangle on blue. Those before it are red.
static VkBool32 draw(int number) {
    uint32_t index;
    TRY(v.acquire(v.device, v.swapchain, UINT64_MAX, v.taken, VK_NULL_HANDLE, &index));
    TRY(vkWaitForFences(v.device, 1, &v.done, VK_TRUE, UINT64_MAX));
    TRY(vkResetFences(v.device, 1, &v.done));
    if (!begin()) return VK_FALSE;
    VkClearValue blue = {.color = {{0, 0, 1, 0}}};
    VkRenderPassBeginInfo pass = {VK_STRUCTURE_TYPE_RENDER_PASS_BEGIN_INFO, .renderPass = v.pass, .framebuffer = v.frames[index],
        .renderArea = {.extent = v.size}, .clearValueCount = 1, .pClearValues = &blue};
    vkCmdBeginRenderPass(v.commands, &pass, VK_SUBPASS_CONTENTS_INLINE);
    vkCmdBindPipeline(v.commands, VK_PIPELINE_BIND_POINT_GRAPHICS, v.pipeline);
    VkViewport viewport = {0, 0, v.size.width, v.size.height, 0, 1};
    VkRect2D scissor = {.extent = v.size};
    vkCmdSetViewport(v.commands, 0, 1, &viewport);
    vkCmdSetScissor(v.commands, 0, 1, &scissor);
    vkCmdSetLineWidth(v.commands, 1);
    VkDeviceSize start = 0;
    vkCmdBindVertexBuffers(v.commands, 0, 1, &v.corners, &start);
    int is_last = number == FRAMES - 1;
    float constants[6] = {!is_last, is_last, 0, 1, 0.5f, 0.5f};
    vkCmdPushConstants(v.commands, v.layout, VK_SHADER_STAGE_VERTEX_BIT, 0, 24, constants);
    vkCmdDraw(v.commands, 3, 1, 0, 0);
    vkCmdEndRenderPass(v.commands);
    TRY(vkEndCommandBuffer(v.commands));
    VkPipelineStageFlags stage = VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT;
    VkSubmitInfo submit = {VK_STRUCTURE_TYPE_SUBMIT_INFO, .waitSemaphoreCount = 1, .pWaitSemaphores = &v.taken,
        .pWaitDstStageMask = &stage, .commandBufferCount = 1, .pCommandBuffers = &v.commands, .signalSemaphoreCount = 1,
        .pSignalSemaphores = &v.drawn};
    TRY(vkQueueSubmit(v.queue, 1, &submit, v.done));
    VkPresentInfoKHR shown = {VK_STRUCTURE_TYPE_PRESENT_INFO_KHR, .waitSemaphoreCount = 1, .pWaitSemaphores = &v.drawn,
        .swapchainCount = 1, .pSwapchains = &v.swapchain, .pImageIndices = &index};
    TRY(v.present(v.queue, &shown));
    return VK_TRUE;
}

static void show(void) {
    if (!make_swapchain()) return;
    for (int i = 0; i < FRAMES; i++) {
        if (!draw(i)) return;
    }
    vkDeviceWaitIdle(v.device);
    LOG("shown");
}

static VkBool32 has_window(ANativeWindow* window) {
    VkAndroidSurfaceCreateInfoKHR info = {VK_STRUCTURE_TYPE_ANDROID_SURFACE_CREATE_INFO_KHR, .window = window};
    TRY(vkCreateAndroidSurfaceKHR(v.instance, &info, NULL, &v.surface));
    return VK_TRUE;
}

static void on_command(struct android_app* app, int32_t command) {
    if (command == APP_CMD_INIT_WINDOW) {
        if (v.device == VK_NULL_HANDLE && !(open_card() && fill_buffer() && make_objects())) return;
        if (has_window(app->window)) show();
    } else if (command == APP_CMD_WINDOW_RESIZED && v.surface != VK_NULL_HANDLE) {
        show();
    } else if (command == APP_CMD_TERM_WINDOW && v.surface != VK_NULL_HANDLE) {
        end_pictures();
        vkDestroySwapchainKHR(v.device, v.swapchain, NULL);
        vkDestroySurfaceKHR(v.instance, v.surface, NULL);
        v.swapchain = VK_NULL_HANDLE;
        v.surface = VK_NULL_HANDLE;
        LOG("window gone");
    }
}

void android_main(struct android_app* app) {
    app->onAppCmd = on_command;
    while (!app->destroyRequested) {
        struct android_poll_source* source = NULL;
        ALooper_pollOnce(-1, NULL, NULL, (void**)&source);
        if (source != NULL) source->process(app, source);
    }
}

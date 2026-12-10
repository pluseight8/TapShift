/* x86-64 Android Vulkan command and readback probe. See docs/arc-runtime-lab.md. */
#include <vulkan/vulkan.h>

/* The probe uses the guest Vulkan loader and does not require an Android CRT. */
static void write_bytes(const char *text, unsigned long count) {
    long result;
    __asm__ volatile ("syscall" : "=a"(result) : "a"(1L), "D"(1L), "S"(text), "d"(count)
        : "rcx", "r11", "memory");
    (void)result;
}

static void print(const char *text) {
    unsigned long count = 0;
    while (text[count]) count++;
    write_bytes(text, count);
}

static void number(unsigned value) {
    char text[16];
    unsigned start = sizeof text;
    do { text[--start] = '0' + value % 10; } while ((value /= 10));
    write_bytes(text + start, sizeof text - start);
}

static __attribute__((noreturn)) void finish(int code) {
    __asm__ volatile ("syscall" :: "a"(60L), "D"((long)code) : "rcx", "r11", "memory");
    __builtin_unreachable();
}

static void expect(VkResult result, const char *operation) {
    if (result == VK_SUCCESS) return;
    print(operation); print(" failed: ");
    if (result < 0) print("-");
    number(result < 0 ? (unsigned)-result : (unsigned)result);
    print("\n");
    finish(1);
}

static VkPhysicalDeviceMemoryProperties memory;
static VkQueueFamilyProperties queues[32];
static VkPhysicalDeviceProperties properties;
static const VkApplicationInfo application = {
    .sType = VK_STRUCTURE_TYPE_APPLICATION_INFO,
    .pApplicationName = "TapShift AOSP graphics probe",
    .apiVersion = VK_API_VERSION_1_0,
};

__attribute__((noreturn)) void probe(void) {
    enum { bytes = 4096 };
    const uint32_t pattern = 0x1674ab3e;
    const VkInstanceCreateInfo instance_info = {
        .sType = VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO, .pApplicationInfo = &application,
    };
    VkInstance instance;
    VkPhysicalDevice devices[8], gpu = VK_NULL_HANDLE;
    uint32_t count = sizeof devices / sizeof *devices;
    expect(vkCreateInstance(&instance_info, 0, &instance), "vkCreateInstance");
    expect(vkEnumeratePhysicalDevices(instance, &count, devices), "vkEnumeratePhysicalDevices");
    for (uint32_t i = 0; i < count; ++i) {
        vkGetPhysicalDeviceProperties(devices[i], &properties);
        if (properties.vendorID == 0x8086 && properties.deviceType == VK_PHYSICAL_DEVICE_TYPE_INTEGRATED_GPU) {
            gpu = devices[i];
            break;
        }
    }
    if (!gpu) {
        print("No Intel integrated Vulkan GPU\n");
        finish(1);
    }
    print("device="); print(properties.deviceName); print("\n");
    print("vendor_id="); number(properties.vendorID); print("\n");
    print("device_id="); number(properties.deviceID); print("\n");
    print("vulkan="); number(VK_API_VERSION_MAJOR(properties.apiVersion)); print(".");
    number(VK_API_VERSION_MINOR(properties.apiVersion)); print(".");
    number(VK_API_VERSION_PATCH(properties.apiVersion)); print("\n");

    count = sizeof queues / sizeof *queues;
    vkGetPhysicalDeviceQueueFamilyProperties(gpu, &count, queues);
    uint32_t family = 0;
    for (; family < count; ++family) if (queues[family].queueFlags & VK_QUEUE_GRAPHICS_BIT) break;
    if (family == count) {
        print("No Vulkan graphics queue\n");
        finish(1);
    }
    const float priority = 1.0f;
    const VkDeviceQueueCreateInfo queue_info = {
        .sType = VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO,
        .queueFamilyIndex = family, .queueCount = 1, .pQueuePriorities = &priority,
    };
    const VkDeviceCreateInfo device_info = {
        .sType = VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO,
        .queueCreateInfoCount = 1, .pQueueCreateInfos = &queue_info,
    };
    VkDevice device;
    VkQueue queue;
    expect(vkCreateDevice(gpu, &device_info, 0, &device), "vkCreateDevice");
    vkGetDeviceQueue(device, family, 0, &queue);
    vkGetPhysicalDeviceMemoryProperties(gpu, &memory);
    const VkBufferCreateInfo buffer_info = {
        .sType = VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO,
        .size = bytes, .usage = VK_BUFFER_USAGE_TRANSFER_DST_BIT,
    };
    VkBuffer buffer;
    VkMemoryRequirements requirements;
    expect(vkCreateBuffer(device, &buffer_info, 0, &buffer), "vkCreateBuffer");
    vkGetBufferMemoryRequirements(device, buffer, &requirements);
    const VkMemoryPropertyFlags flags = VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT;
    uint32_t memory_type = 0;
    for (; memory_type < memory.memoryTypeCount; ++memory_type) {
        if (!(requirements.memoryTypeBits & (1u << memory_type))) continue;
        if ((memory.memoryTypes[memory_type].propertyFlags & flags) == flags) break;
    }
    if (memory_type == memory.memoryTypeCount) {
        print("No coherent Vulkan memory visible to the CPU\n");
        finish(1);
    }
    const VkMemoryAllocateInfo allocation = {
        .sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO,
        .allocationSize = requirements.size, .memoryTypeIndex = memory_type,
    };
    VkDeviceMemory storage;
    expect(vkAllocateMemory(device, &allocation, 0, &storage), "vkAllocateMemory");
    expect(vkBindBufferMemory(device, buffer, storage, 0), "vkBindBufferMemory");

    const VkCommandPoolCreateInfo pool_info = {
        .sType = VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO, .queueFamilyIndex = family,
    };
    const VkCommandBufferBeginInfo begin = {.sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO};
    VkCommandPool pool;
    VkCommandBuffer command;
    expect(vkCreateCommandPool(device, &pool_info, 0, &pool), "vkCreateCommandPool");
    const VkCommandBufferAllocateInfo command_info = {
        .sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO,
        .commandPool = pool, .commandBufferCount = 1,
    };
    expect(vkAllocateCommandBuffers(device, &command_info, &command), "vkAllocateCommandBuffers");
    expect(vkBeginCommandBuffer(command, &begin), "vkBeginCommandBuffer");
    vkCmdFillBuffer(command, buffer, 0, bytes, pattern);
    const VkMemoryBarrier readback = {
        .sType = VK_STRUCTURE_TYPE_MEMORY_BARRIER,
        .srcAccessMask = VK_ACCESS_TRANSFER_WRITE_BIT, .dstAccessMask = VK_ACCESS_HOST_READ_BIT,
    };
    vkCmdPipelineBarrier(command, VK_PIPELINE_STAGE_TRANSFER_BIT, VK_PIPELINE_STAGE_HOST_BIT,
        0, 1, &readback, 0, 0, 0, 0);
    expect(vkEndCommandBuffer(command), "vkEndCommandBuffer");
    const VkFenceCreateInfo fence_info = {.sType = VK_STRUCTURE_TYPE_FENCE_CREATE_INFO};
    const VkSubmitInfo submit = {
        .sType = VK_STRUCTURE_TYPE_SUBMIT_INFO, .commandBufferCount = 1, .pCommandBuffers = &command,
    };
    VkFence fence;
    expect(vkCreateFence(device, &fence_info, 0, &fence), "vkCreateFence");
    expect(vkQueueSubmit(queue, 1, &submit, fence), "vkQueueSubmit");
    expect(vkWaitForFences(device, 1, &fence, VK_TRUE, 8ull * 1000 * 1000 * 1000), "vkWaitForFences");
    void *mapped;
    expect(vkMapMemory(device, storage, 0, bytes, 0, &mapped), "vkMapMemory");
    const uint32_t *words = mapped;
    for (unsigned i = 0; i < bytes / sizeof *words; ++i) {
        if (words[i] != pattern) {
            print("Vulkan readback differs at word "); number(i); print("\n");
            finish(1);
        }
    }
    vkUnmapMemory(device, storage);
    vkDestroyFence(device, fence, 0);
    vkDestroyCommandPool(device, pool, 0);
    vkDestroyBuffer(device, buffer, 0);
    vkFreeMemory(device, storage, 0);
    vkDestroyDevice(device, 0);
    vkDestroyInstance(instance, 0);
    print("readback=4096 bytes match vkCmdFillBuffer pattern\n");
    finish(0);
}

__asm__(".global _start\n_start:\n\tandq $-16, %rsp\n\tcall probe\n\t");

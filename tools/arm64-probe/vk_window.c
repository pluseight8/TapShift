/* ARM64 Vulkan WSI. Use real presentable images and Android's consumer
 * fence. Each frame has a unique colour and two independently cleared areas.
 * Two submissions can be in flight on a display. The separate ImageReader
 * case waits for each frame to check its identity. */
#define VK_USE_PLATFORM_ANDROID_KHR
#include <vulkan/vulkan.h>
#include <android/native_window_jni.h>
#include <stdio.h>
#include <stdlib.h>
#include "graphics_jni.h"

enum { IN_FLIGHT = 2, MAX_IMAGES = 16, MAX_GPUS = 16, MAX_FAMILIES = 64, MAX_FORMATS = 128 };
static const uint64_t timeout_ns = 3000000000ULL;

struct Flight {
    VkCommandBuffer cmd;
    VkFence done;
    VkSemaphore acquired;
};

struct Target {
    VkInstance instance;
    VkSurfaceKHR surface;
    VkPhysicalDevice gpu;
    uint32_t family;
    VkDevice device;
    VkQueue queue;
    VkExtent2D extent;
    VkSwapchainKHR swapchain;
    VkImageView views[MAX_IMAGES];
    VkFramebuffer frames[MAX_IMAGES];
    uint32_t count;
    VkRenderPass pass;
    VkCommandPool pool;
    struct Flight flight[IN_FLIGHT];
    VkSemaphore ready[MAX_IMAGES];
    PFN_vkAcquireNextImageKHR acquire;
    PFN_vkQueuePresentKHR present;
    char error[192];
};

#define CHECK(call) do { \
    VkResult r = (call); \
    if (r != VK_SUCCESS) { \
        snprintf(t->error, sizeof t->error, "%.128s returned %d", #call, r); \
        return false; \
    } \
} while (0)

#define REQUIRE(test, message) do { \
    if (!(test)) { snprintf(t->error, sizeof t->error, "%s", message); return false; } \
} while (0)

static bool connect_surface(struct Target *t, ANativeWindow *window) {
    const char *extensions[] = {VK_KHR_SURFACE_EXTENSION_NAME, VK_KHR_ANDROID_SURFACE_EXTENSION_NAME};
    const VkInstanceCreateInfo info = {
        .sType = VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO,
        .enabledExtensionCount = 2, .ppEnabledExtensionNames = extensions,
    };
    CHECK(vkCreateInstance(&info, NULL, &t->instance));
    const VkAndroidSurfaceCreateInfoKHR android = {
        .sType = VK_STRUCTURE_TYPE_ANDROID_SURFACE_CREATE_INFO_KHR, .window = window,
    };
    PFN_vkCreateAndroidSurfaceKHR create = (PFN_vkCreateAndroidSurfaceKHR)
            vkGetInstanceProcAddr(t->instance, "vkCreateAndroidSurfaceKHR");
    REQUIRE(create, "No vkCreateAndroidSurfaceKHR");
    CHECK(create(t->instance, &android, NULL, &t->surface));

    VkPhysicalDevice devices[MAX_GPUS];
    uint32_t n = MAX_GPUS;
    CHECK(vkEnumeratePhysicalDevices(t->instance, &n, devices));
    for (uint32_t i = 0; i < n; ++i) {
        VkPhysicalDeviceProperties props;
        vkGetPhysicalDeviceProperties(devices[i], &props);
        if ((props.deviceType != VK_PHYSICAL_DEVICE_TYPE_INTEGRATED_GPU &&
             props.deviceType != VK_PHYSICAL_DEVICE_TYPE_DISCRETE_GPU) ||
                software_renderer(props.deviceName)) continue;
        VkQueueFamilyProperties queues[MAX_FAMILIES];
        uint32_t count = MAX_FAMILIES;
        vkGetPhysicalDeviceQueueFamilyProperties(devices[i], &count, queues);
        for (uint32_t j = 0; j < count; ++j) {
            if (!queues[j].queueCount || !(queues[j].queueFlags & VK_QUEUE_GRAPHICS_BIT)) continue;
            VkBool32 supported = VK_FALSE;
            CHECK(vkGetPhysicalDeviceSurfaceSupportKHR(devices[i], j, t->surface, &supported));
            if (!supported) continue;
            t->gpu = devices[i];
            t->family = j;
            return true;
        }
    }
    snprintf(t->error, sizeof t->error, "No present-capable hardware graphics queue");
    return false;
}

static bool swapchain(struct Target *t, ANativeWindow *window) {
    const float priority = 1.0f;
    const VkDeviceQueueCreateInfo queue = {
        .sType = VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO,
        .queueFamilyIndex = t->family, .queueCount = 1, .pQueuePriorities = &priority,
    };
    const char *extension = VK_KHR_SWAPCHAIN_EXTENSION_NAME;
    const VkDeviceCreateInfo device = {
        .sType = VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO,
        .queueCreateInfoCount = 1, .pQueueCreateInfos = &queue,
        .enabledExtensionCount = 1, .ppEnabledExtensionNames = &extension,
    };
    CHECK(vkCreateDevice(t->gpu, &device, NULL, &t->device));
    vkGetDeviceQueue(t->device, t->family, 0, &t->queue);
    t->acquire = (PFN_vkAcquireNextImageKHR)vkGetDeviceProcAddr(t->device, "vkAcquireNextImageKHR");
    t->present = (PFN_vkQueuePresentKHR)vkGetDeviceProcAddr(t->device, "vkQueuePresentKHR");
    REQUIRE(t->acquire && t->present, "Missing dynamic Vulkan WSI functions");

    VkSurfaceCapabilitiesKHR caps;
    CHECK(vkGetPhysicalDeviceSurfaceCapabilitiesKHR(t->gpu, t->surface, &caps));
    REQUIRE(caps.supportedUsageFlags & VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT, "Not a colour attachment");
    VkSurfaceFormatKHR formats[MAX_FORMATS];
    uint32_t n = MAX_FORMATS;
    CHECK(vkGetPhysicalDeviceSurfaceFormatsKHR(t->gpu, t->surface, &n, formats));
    bool rgba = false;
    for (uint32_t i = 0; i < n; ++i) {
        if (formats[i].format == VK_FORMAT_R8G8B8A8_UNORM &&
                formats[i].colorSpace == VK_COLOR_SPACE_SRGB_NONLINEAR_KHR) rgba = true;
    }
    REQUIRE(rgba, "No RGBA8 UNORM swapchain format");
    const int w = ANativeWindow_getWidth(window);
    const int h = ANativeWindow_getHeight(window);
    REQUIRE(w > 1 && h > 1, "Invalid native window size");
    t->extent = (VkExtent2D){(uint32_t)w, (uint32_t)h};
    if (caps.currentExtent.width != UINT32_MAX) t->extent = caps.currentExtent;
    REQUIRE(t->extent.width == (uint32_t)w && t->extent.height == (uint32_t)h, "Unexpected surface size");

    const VkSwapchainCreateInfoKHR create = {
        .sType = VK_STRUCTURE_TYPE_SWAPCHAIN_CREATE_INFO_KHR,
        .surface = t->surface, .minImageCount = caps.minImageCount,
        .imageFormat = VK_FORMAT_R8G8B8A8_UNORM, .imageColorSpace = VK_COLOR_SPACE_SRGB_NONLINEAR_KHR,
        .imageExtent = t->extent, .imageArrayLayers = 1,
        .imageUsage = VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT, .imageSharingMode = VK_SHARING_MODE_EXCLUSIVE,
        .preTransform = caps.currentTransform,
        .compositeAlpha = caps.supportedCompositeAlpha & (0u - caps.supportedCompositeAlpha),
        .presentMode = VK_PRESENT_MODE_FIFO_KHR, .clipped = VK_TRUE,
    };
    CHECK(vkCreateSwapchainKHR(t->device, &create, NULL, &t->swapchain));
    return true;
}

static bool resources(struct Target *t) {
    const VkAttachmentDescription colour = {
        .format = VK_FORMAT_R8G8B8A8_UNORM, .samples = VK_SAMPLE_COUNT_1_BIT,
        .loadOp = VK_ATTACHMENT_LOAD_OP_CLEAR, .storeOp = VK_ATTACHMENT_STORE_OP_STORE,
        .stencilLoadOp = VK_ATTACHMENT_LOAD_OP_DONT_CARE, .stencilStoreOp = VK_ATTACHMENT_STORE_OP_DONT_CARE,
        .initialLayout = VK_IMAGE_LAYOUT_UNDEFINED, .finalLayout = VK_IMAGE_LAYOUT_PRESENT_SRC_KHR,
    };
    const VkAttachmentReference ref = {0, VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL};
    const VkSubpassDescription subpass = {
        .pipelineBindPoint = VK_PIPELINE_BIND_POINT_GRAPHICS,
        .colorAttachmentCount = 1, .pColorAttachments = &ref,
    };
    // Delay even the initial layout transition until the acquire wait.
    const VkSubpassDependency acquire = {
        .srcSubpass = VK_SUBPASS_EXTERNAL, .dstSubpass = 0,
        .srcStageMask = VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT,
        .dstStageMask = VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT,
        .dstAccessMask = VK_ACCESS_COLOR_ATTACHMENT_WRITE_BIT,
    };
    const VkRenderPassCreateInfo pass = {
        .dependencyCount = 1, .pDependencies = &acquire,
        .sType = VK_STRUCTURE_TYPE_RENDER_PASS_CREATE_INFO,
        .attachmentCount = 1, .pAttachments = &colour, .subpassCount = 1, .pSubpasses = &subpass,
    };
    CHECK(vkCreateRenderPass(t->device, &pass, NULL, &t->pass));
    VkImage images[MAX_IMAGES];
    t->count = MAX_IMAGES;
    CHECK(vkGetSwapchainImagesKHR(t->device, t->swapchain, &t->count, images));
    REQUIRE(t->count && t->count <= MAX_IMAGES, "Invalid swapchain image count");
    const VkSemaphoreCreateInfo sem = {.sType = VK_STRUCTURE_TYPE_SEMAPHORE_CREATE_INFO};
    for (uint32_t i = 0; i < t->count; ++i) {
        // A submission fence does not cover the presentation engine.
        // Reuse a present semaphore only after re-acquiring its image.
        CHECK(vkCreateSemaphore(t->device, &sem, NULL, &t->ready[i]));
        const VkImageViewCreateInfo view = {
            .sType = VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO, .image = images[i],
            .viewType = VK_IMAGE_VIEW_TYPE_2D, .format = colour.format,
            .subresourceRange = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1},
        };
        CHECK(vkCreateImageView(t->device, &view, NULL, &t->views[i]));
        const VkFramebufferCreateInfo frame = {
            .sType = VK_STRUCTURE_TYPE_FRAMEBUFFER_CREATE_INFO, .renderPass = t->pass,
            .attachmentCount = 1, .pAttachments = &t->views[i],
            .width = t->extent.width, .height = t->extent.height, .layers = 1,
        };
        CHECK(vkCreateFramebuffer(t->device, &frame, NULL, &t->frames[i]));
    }
    const VkCommandPoolCreateInfo pool = {
        .sType = VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO, .queueFamilyIndex = t->family,
        .flags = VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT,
    };
    CHECK(vkCreateCommandPool(t->device, &pool, NULL, &t->pool));
    const VkCommandBufferAllocateInfo command = {
        .sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO,
        .commandPool = t->pool, .commandBufferCount = 1,
    };
    const VkFenceCreateInfo fence = {
        .sType = VK_STRUCTURE_TYPE_FENCE_CREATE_INFO, .flags = VK_FENCE_CREATE_SIGNALED_BIT,
    };
    for (unsigned i = 0; i < IN_FLIGHT; ++i) {
        struct Flight *slot = &t->flight[i];
        CHECK(vkAllocateCommandBuffers(t->device, &command, &slot->cmd));
        CHECK(vkCreateFence(t->device, &fence, NULL, &slot->done));
        CHECK(vkCreateSemaphore(t->device, &sem, NULL, &slot->acquired));
    }
    return true;
}

static bool draw(struct Target *t, jint frame) {
    struct Flight *slot = &t->flight[frame % IN_FLIGHT];
    CHECK(vkWaitForFences(t->device, 1, &slot->done, VK_TRUE, timeout_ns));
    uint32_t index = UINT32_MAX;
    CHECK(t->acquire(t->device, t->swapchain, timeout_ns, slot->acquired, VK_NULL_HANDLE, &index));
    REQUIRE(index < t->count, "Invalid swapchain image index");
    CHECK(vkResetFences(t->device, 1, &slot->done));
    CHECK(vkResetCommandBuffer(slot->cmd, 0));
    const VkCommandBufferBeginInfo begin = {.sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO};
    CHECK(vkBeginCommandBuffer(slot->cmd, &begin));
    const float red = (float)(frame + 1) / 255.0f;
    const VkClearValue left = {.color.float32 = {red, 1, 0, 1}};
    const VkRenderPassBeginInfo pass = {
        .sType = VK_STRUCTURE_TYPE_RENDER_PASS_BEGIN_INFO,
        .renderPass = t->pass, .framebuffer = t->frames[index],
        .renderArea.extent = t->extent, .clearValueCount = 1, .pClearValues = &left,
    };
    vkCmdBeginRenderPass(slot->cmd, &pass, VK_SUBPASS_CONTENTS_INLINE);
    const VkClearAttachment right = {
        .aspectMask = VK_IMAGE_ASPECT_COLOR_BIT, .colorAttachment = 0,
        .clearValue.color.float32 = {red, 0, 1, 1},
    };
    uint32_t center = t->extent.width / 2;
    const VkClearRect area = {
        .rect = {{(int32_t)center, 0}, {t->extent.width - center, t->extent.height}},
        .layerCount = 1,
    };
    vkCmdClearAttachments(slot->cmd, 1, &right, 1, &area);
    vkCmdEndRenderPass(slot->cmd);
    CHECK(vkEndCommandBuffer(slot->cmd));
    const VkPipelineStageFlags stage = VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT;
    const VkSubmitInfo submit = {
        .sType = VK_STRUCTURE_TYPE_SUBMIT_INFO,
        .waitSemaphoreCount = 1, .pWaitSemaphores = &slot->acquired, .pWaitDstStageMask = &stage,
        .commandBufferCount = 1, .pCommandBuffers = &slot->cmd,
        .signalSemaphoreCount = 1, .pSignalSemaphores = &t->ready[index],
    };
    CHECK(vkQueueSubmit(t->queue, 1, &submit, slot->done));
    const VkPresentInfoKHR present = {
        .sType = VK_STRUCTURE_TYPE_PRESENT_INFO_KHR,
        .waitSemaphoreCount = 1, .pWaitSemaphores = &t->ready[index],
        .swapchainCount = 1, .pSwapchains = &t->swapchain, .pImageIndices = &index,
    };
    CHECK(t->present(t->queue, &present));
    return true;
}

static bool cleanup(struct Target *t) {
    VkResult idle = VK_SUCCESS;
    if (t->device) {
        idle = vkDeviceWaitIdle(t->device);
        for (unsigned i = 0; i < IN_FLIGHT; ++i) {
            struct Flight *slot = &t->flight[i];
            if (slot->done) vkDestroyFence(t->device, slot->done, NULL);
            if (slot->acquired) vkDestroySemaphore(t->device, slot->acquired, NULL);
        }
        if (t->pool) vkDestroyCommandPool(t->device, t->pool, NULL);
        for (uint32_t i = 0; i < MAX_IMAGES; ++i) {
            if (t->ready[i]) vkDestroySemaphore(t->device, t->ready[i], NULL);
            if (t->frames[i]) vkDestroyFramebuffer(t->device, t->frames[i], NULL);
            if (t->views[i]) vkDestroyImageView(t->device, t->views[i], NULL);
        }
        if (t->pass) vkDestroyRenderPass(t->device, t->pass, NULL);
        if (t->swapchain) vkDestroySwapchainKHR(t->device, t->swapchain, NULL);
        vkDestroyDevice(t->device, NULL);
    }
    if (t->surface) vkDestroySurfaceKHR(t->instance, t->surface, NULL);
    if (t->instance) vkDestroyInstance(t->instance, NULL);
    if (idle != VK_SUCCESS && !t->error[0]) {
        snprintf(t->error, sizeof t->error, "vkDeviceWaitIdle returned %d", idle);
    }
    return idle == VK_SUCCESS;
}

JNIEXPORT jboolean JNICALL
Java_io_github_pluseight8_tapshiftarm64_Arm64Probe_presentVulkan(
        JNIEnv *env, jclass type, jobject result, jobject surface, jobject observer,
        jint frames, jboolean each) {
    (void)type;
    jmethodID put = bundle_put_string(env, result);
    if (!put) return JNI_FALSE;
    jclass cls = (*env)->GetObjectClass(env, observer);
    if (!cls) return JNI_FALSE;
    jmethodID check = (*env)->GetMethodID(env, cls, "verify", "(I)V");
    (*env)->DeleteLocalRef(env, cls);
    if (!check) return JNI_FALSE;
    ANativeWindow *window = ANativeWindow_fromSurface(env, surface);
    struct Target t = {0};
    bool passed = false;
    if (!window) {
        snprintf(t.error, sizeof t.error, "ANativeWindow_fromSurface failed");
    } else if (connect_surface(&t, window) && swapchain(&t, window) && resources(&t)) {
        VkPhysicalDeviceProperties props;
        vkGetPhysicalDeviceProperties(t.gpu, &props);
        result_string(env, result, put, "vulkan_window_device", props.deviceName);
        for (jint i = 0; i < frames; ++i) {
            if (!draw(&t, i)) break;
            if (each || i + 1 == frames) (*env)->CallVoidMethod(env, observer, check, i);
            if ((*env)->ExceptionCheck(env)) break;
            passed = (i + 1 == frames);
        }
    }
    if (!cleanup(&t)) passed = false;
    if (window) ANativeWindow_release(window);
    if ((*env)->ExceptionCheck(env)) return JNI_FALSE;
    if (!passed) result_string(env, result, put, "vulkan_window_error", t.error);
    return passed ? JNI_TRUE : JNI_FALSE;
}

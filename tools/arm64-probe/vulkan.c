#include "graphics_jni.h"

#include <stdio.h>
#include <stdlib.h>
#include <vulkan/vulkan.h>

VkResult tapshift_vk_readback(VkPhysicalDevice gpu, uint32_t family, uint32_t pattern,
                             bool prefill, const char **failure, bool *pending,
                             uint32_t *bad_index, uint32_t *actual);

static bool transfer_family(VkPhysicalDevice device, uint32_t *family) {
    uint32_t count = 0;
    vkGetPhysicalDeviceQueueFamilyProperties(device, &count, NULL);
    if (!count) return false;
    VkQueueFamilyProperties *queues = calloc(count, sizeof *queues);
    if (!queues) return false;
    vkGetPhysicalDeviceQueueFamilyProperties(device, &count, queues);
    const VkQueueFlags usable = VK_QUEUE_TRANSFER_BIT | VK_QUEUE_GRAPHICS_BIT | VK_QUEUE_COMPUTE_BIT;
    uint32_t index = 0;
    for (; index < count; ++index) {
        if (queues[index].queueCount && (queues[index].queueFlags & usable)) break;
    }
    free(queues);
    *family = index;
    return index < count;
}

JNIEXPORT jboolean JNICALL
Java_io_github_pluseight8_tapshiftarm64_Arm64Probe_vulkanReadback(
    JNIEnv *env, jclass type, jobject bundle, jboolean prefill) {
    (void)type;
    jmethodID put = bundle_put_string(env, bundle);
    if (!put) {
        return JNI_FALSE;
    }

    const VkApplicationInfo application = {
        .sType = VK_STRUCTURE_TYPE_APPLICATION_INFO,
        .pApplicationName = "TapShift ARM64 graphics probe", .apiVersion = VK_API_VERSION_1_0,
    };
    const VkInstanceCreateInfo create_info = {
        .sType = VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO, .pApplicationInfo = &application,
    };
    VkInstance instance = VK_NULL_HANDLE;
    VkPhysicalDevice *devices = NULL;
    uint32_t count = 0;
    bool pending = false;
    const char *failure = NULL;
    VkResult status = vkCreateInstance(&create_info, NULL, &instance);
    char detail[256];
    if (status != VK_SUCCESS) {
        failure = "vkCreateInstance failed";
        goto cleanup;
    }
    status = vkEnumeratePhysicalDevices(instance, &count, NULL);
    if (status != VK_SUCCESS || count == 0) {
        failure = "Vulkan reported no physical devices";
        goto cleanup;
    }
    devices = calloc(count, sizeof *devices);
    if (!devices) {
        failure = "Could not allocate Vulkan device list";
        goto cleanup;
    }
    status = vkEnumeratePhysicalDevices(instance, &count, devices);
    if (status != VK_SUCCESS) {
        failure = "vkEnumeratePhysicalDevices failed";
        goto cleanup;
    }

    VkPhysicalDevice gpu = VK_NULL_HANDLE;
    VkPhysicalDeviceProperties properties;
    VkPhysicalDeviceProperties rejected;
    bool has_software = false;
    uint32_t family;
    for (uint32_t i = 0; i < count; ++i) {
        vkGetPhysicalDeviceProperties(devices[i], &properties);
        if (properties.deviceType == VK_PHYSICAL_DEVICE_TYPE_CPU ||
            software_renderer(properties.deviceName)) {
            rejected = properties;
            has_software = true;
            continue;
        }
        if (properties.deviceType != VK_PHYSICAL_DEVICE_TYPE_INTEGRATED_GPU &&
            properties.deviceType != VK_PHYSICAL_DEVICE_TYPE_DISCRETE_GPU) continue;
        if (transfer_family(devices[i], &family)) {
            gpu = devices[i];
            break;
        }
    }
    if (!gpu && !has_software) {
        failure = "Vulkan did not report an integrated or discrete GPU with a transfer queue";
        goto cleanup;
    }
    if (!gpu) properties = rejected;
    result_string(env, bundle, put, "vulkan_software", gpu ? "false" : "true");
    result_string(env, bundle, put, "vulkan_device", properties.deviceName);
    result_string(env, bundle, put, "vulkan_device_type", !gpu ? "software" :
                  properties.deviceType == VK_PHYSICAL_DEVICE_TYPE_INTEGRATED_GPU ? "integrated" : "discrete");
    snprintf(detail, sizeof detail, "%u", properties.vendorID);
    result_string(env, bundle, put, "vulkan_vendor_id", detail);
    snprintf(detail, sizeof detail, "%u", properties.deviceID);
    result_string(env, bundle, put, "vulkan_device_id", detail);
    snprintf(detail, sizeof detail, "%u.%u.%u", VK_API_VERSION_MAJOR(properties.apiVersion),
             VK_API_VERSION_MINOR(properties.apiVersion), VK_API_VERSION_PATCH(properties.apiVersion));
    result_string(env, bundle, put, "vulkan_version", detail);
    if (!gpu) {
        failure = "Vulkan found a software renderer and no supported hardware device";
        goto cleanup;
    }

    const uint32_t patterns[] = {0x29b07a4d, 0x1674ab3e};
    size_t i = 0;
    for (; i < sizeof patterns / sizeof *patterns; ++i) {
        uint32_t bad_index, actual;
        status = tapshift_vk_readback(gpu, family, patterns[i], prefill == JNI_TRUE,
                                      &failure, &pending, &bad_index, &actual);
        if (status != VK_SUCCESS) {
            if (bad_index != UINT32_MAX) {
                snprintf(detail, sizeof detail, "%u: actual=0x%08x expected=0x%08x",
                         bad_index, actual, patterns[i]);
                result_string(env, bundle, put, "vulkan_first_mismatch", detail);
            }
            break;
        }
    }
    snprintf(detail, sizeof detail, "%zu", i);
    result_string(env, bundle, put, "vulkan_patterns_passed", detail);
    result_string(env, bundle, put, "vulkan_cpu_prefill", prefill == JNI_TRUE ? "true" : "false");
    if (status == VK_SUCCESS) {
        result_string(env, bundle, put, "vulkan_readback", "4096");
    }

cleanup:
    if (failure) {
        if (status == VK_SUCCESS) {
            result_string(env, bundle, put, "vulkan_error", failure);
        } else {
            snprintf(detail, sizeof detail, "%s (VkResult %d)", failure, status);
            result_string(env, bundle, put, "vulkan_error", detail);
        }
    }
    free(devices);
    if (instance && !pending) vkDestroyInstance(instance, NULL);
    return failure ? JNI_FALSE : JNI_TRUE;
}

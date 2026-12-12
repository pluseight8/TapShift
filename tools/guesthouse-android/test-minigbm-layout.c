/* Exercise the patched allocator with the RGBA request captured on Bazzite.
 * The only simulated boundary is the kernel's DRM ioctl interface. */
#include "virtgpu_virgl.c"

struct virtgpu_param params[param_max] = {
    [param_3d].value = 1,
    [param_host_visible].value = 1,
    [param_resource_blob].value = 1,
};

static const uint32_t shared = VIRTGPU_BLOB_FLAG_USE_SHAREABLE | VIRTGPU_BLOB_FLAG_USE_CROSS_DEVICE;
static const uint32_t bind_flags = VIRGL_BIND_SHARED | VIRGL_BIND_SAMPLER_VIEW |
                                  VIRGL_BIND_RENDER_TARGET | VIRGL_BIND_MINIGBM_SW_READ_OFTEN;
static bool extended;
static unsigned blobs, queries, closes, classic, reads, waits;

int drmIoctl(int fd, unsigned long command, void *arg)
{
    assert(fd == -1);
    switch (command) {
    case DRM_IOCTL_VIRTGPU_RESOURCE_CREATE_BLOB: {
        struct drm_virtgpu_resource_create_blob *req = arg;
        const uint32_t *cmd = (const uint32_t *)(uintptr_t)req->cmd;
        assert(req->blob_mem == VIRTGPU_BLOB_MEM_HOST3D);
        assert(req->cmd_size == (VIRGL_PIPE_RES_CREATE_SIZE + 1) * sizeof(*cmd));
        assert(cmd[VIRGL_PIPE_RES_CREATE_WIDTH] == 220 && cmd[VIRGL_PIPE_RES_CREATE_HEIGHT] == 4);
        assert(cmd[VIRGL_PIPE_RES_CREATE_FORMAT] == VIRGL_FORMAT_R8G8B8A8_UNORM);
        assert(cmd[VIRGL_PIPE_RES_CREATE_BIND] == bind_flags);
        if (!blobs) {
            assert(req->blob_flags == shared);
            assert(req->size == 220 * 4 * 4);
        } else {
            assert(extended && closes == 1);
            assert(req->blob_flags == (shared | VIRTGPU_BLOB_FLAG_USE_MAPPABLE));
            assert(req->size == PAGE_SIZE);
        }
        req->bo_handle = ++blobs;
        break;
    }
    case DRM_IOCTL_VIRTGPU_RESOURCE_INFO_CROS: {
        struct drm_virtgpu_resource_info_cros *info = arg;
        assert(info->bo_handle == 1 && info->type == VIRTGPU_RESOURCE_INFO_TYPE_EXTENDED);
        queries++;
        if (extended) {
            info->num_planes = 1;
            info->strides[0] = 896;
            info->format_modifier = DRM_FORMAT_MOD_LINEAR;
        } else {
            /* A standard kernel fills blob_mem in the same slot as strides[0]. */
            info->blob_mem = VIRTGPU_BLOB_MEM_HOST3D;
        }
        break;
    }
    case DRM_IOCTL_GEM_CLOSE:
        assert(queries == 1 && ((struct drm_gem_close *)arg)->handle == 1);
        closes++;
        break;
    case DRM_IOCTL_VIRTGPU_RESOURCE_CREATE: {
        struct drm_virtgpu_resource_create *req = arg;
        assert(!extended && closes == 1 && req->bind == bind_flags);
        req->bo_handle = 10;
        classic++;
        break;
    }
    case DRM_IOCTL_VIRTGPU_TRANSFER_FROM_HOST:
        assert(((struct drm_virtgpu_3d_transfer_from_host *)arg)->bo_handle == 10);
        reads++;
        break;
    case DRM_IOCTL_VIRTGPU_WAIT:
        assert(reads == 1 && ((struct drm_virtgpu_3d_wait *)arg)->handle == 10);
        waits++;
        break;
    default:
        assert(0 && "unexpected DRM ioctl");
    }
    return 0;
}

static struct bo allocate(struct driver *drv)
{
    const uint64_t use = BO_USE_SW_READ_OFTEN | BO_USE_TEXTURE | BO_USE_RENDERING;
    struct bo bo = { .drv = drv, .meta = {
        .width = 220, .height = 4, .format = DRM_FORMAT_ABGR8888, .num_planes = 1, .use_flags = use,
    }};
    assert(virgl_bo_create(&bo, 220, 4, bo.meta.format, use) == 0);
    return bo;
}

int main(void)
{
    struct virgl_priv priv = {
        .host_gbm_enabled = true,
        .host_blob_format_lock = PTHREAD_MUTEX_INITIALIZER,
    };
    struct driver drv = { .fd = -1, .priv = &priv };
    struct mapping mapping = { .rect = { .width = 220, .height = 4 } };
    lru_init(&priv.virgl_blob_metadata_cache, MAX_CACHED_FORMATS);

    struct bo bo = allocate(&drv);
    assert(blobs == 1 && queries == 1 && closes == 1 && classic == 1);
    assert(bo.handle.u32 == 10 && bo.meta.strides[0] == 880 && !bo.meta.tiling);
    assert(virgl_bo_invalidate(&bo, &mapping) == 0 && reads == 1 && waits == 1);

    extended = true;
    blobs = queries = closes = 0;
    for (unsigned i = 0; i < 2; i++) {
        bo = allocate(&drv);
        assert(bo.handle.u32 == blobs && bo.meta.strides[0] == 896);
        assert(bo.meta.tiling == (shared | VIRTGPU_BLOB_FLAG_USE_MAPPABLE));
        assert(virgl_bo_invalidate(&bo, &mapping) == 0 && reads == 1 && waits == 1);
        assert(blobs == i + 2 && queries == 1 && closes == 1 && classic == 1);
    }
    assert(priv.virgl_blob_metadata_cache.count == 1);
    free(lru_entry_to_metadata(priv.virgl_blob_metadata_cache.head.next));
    assert(pthread_mutex_destroy(&priv.host_blob_format_lock) == 0);
    puts("minigbm RGBA layout probe, standard DRM fallback and cached extended layout passed");
    return 0;
}

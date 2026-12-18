// Device-relative FSEvents replay for the boot volume. A boot-session UUID
// prevents reuse across boots. Other volumes may be modified while detached.
#include <CoreFoundation/CoreFoundation.h>
#include <CoreServices/CoreServices.h>
#include <dispatch/dispatch.h>
#include <sys/mount.h>
#include <sys/stat.h>
#include <sys/sysctl.h>
#include <sys/time.h>
#include <limits.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

typedef struct {
    uint8_t uuid[16];
    char boot[64];
    uint64_t device;
    uint64_t root_inode;
    uint64_t event_id;
} veliqo_event_cursor;

typedef void (*veliqo_event_callback)(void *, const char *, uint32_t);
typedef struct {
    dispatch_semaphore_t history;
    veliqo_event_callback callback;
    void *context;
    uint64_t last;
    uint64_t since;
    const char *mount;
    int bad;
    int done;
} replay_context;

static int prefix_path(const char *path, const char *prefix) {
    size_t n = strlen(prefix);
    return n == 1 && prefix[0] == '/' ? path[0] == '/' :
        strncmp(path, prefix, n) == 0 && (path[n] == '/' || path[n] == '\0');
}

// Resolve firmlinks through the data volume only after checking identity.
static int identify(const char *path, veliqo_event_cursor *out,
                    char *physical, char *mount, dev_t *device) {
    struct stat root, mapped;
    struct statfs fs;
    char resolved[PATH_MAX];
    if (!realpath(path, resolved) || stat(resolved, &root) ||
        !S_ISDIR(root.st_mode) || statfs(resolved, &fs)) return -1;
    if (strcmp(fs.f_mntonname, "/") && strcmp(fs.f_mntonname, "/System/Volumes/Data"))
        return -1;
    if (!(fs.f_flags & MNT_LOCAL)) return -1;
    if (strlcpy(mount, fs.f_mntonname, PATH_MAX) >= PATH_MAX) return -1;
    if (prefix_path(resolved, mount)) {
        if (strlcpy(physical, resolved, PATH_MAX) >= PATH_MAX) return -1;
    } else {
        if (snprintf(physical, PATH_MAX, "%s%s", mount, resolved) >= PATH_MAX ||
            stat(physical, &mapped) || mapped.st_dev != root.st_dev ||
            mapped.st_ino != root.st_ino) return -1;
    }
    memset(out, 0, sizeof(*out));
    size_t boot_size = sizeof(out->boot);
    if (sysctlbyname("kern.bootsessionuuid", out->boot, &boot_size, NULL, 0) ||
        boot_size == 0 || boot_size > sizeof(out->boot)) return -1;
    CFUUIDRef uuid = FSEventsCopyUUIDForDevice(root.st_dev);
    if (!uuid) return -1;
    CFUUIDBytes b = CFUUIDGetUUIDBytes(uuid);
    memcpy(out->uuid, &b, sizeof(out->uuid));
    CFRelease(uuid);
    out->device = (uint64_t)root.st_dev;
    out->root_inode = (uint64_t)root.st_ino;
    *device = root.st_dev;
    return 0;
}

int veliqo_event_replay(const char *path, const veliqo_event_cursor *old,
    veliqo_event_callback callback, void *context, veliqo_event_cursor *out,
    char *physical_out, size_t capacity);

int veliqo_event_capture(const char *path, veliqo_event_cursor *out) {
    char physical[PATH_MAX], mount[PATH_MAX];
    dev_t device;
    struct timeval now;
    if (identify(path, out, physical, mount, &device) || gettimeofday(&now, NULL)) return -1;
    out->event_id = FSEventsGetLastEventIdForDeviceBeforeTime(device,
        (double)now.tv_sec + (double)now.tv_usec / 1000000.0);
    if (!out->event_id || out->event_id == kFSEventStreamEventIdSinceNow) return -1;
    // The time-based ID can precede a large batch of already recorded events.
    // Drain that history before scanning so old directory events cannot make
    // every reconciliation retry the same interval.
    veliqo_event_cursor start = *out;
    return veliqo_event_replay(path, &start, NULL, NULL, out, physical, sizeof(physical));
}

static void receive_events(ConstFSEventStreamRef stream, void *raw,
    size_t count, void *paths, const FSEventStreamEventFlags flags[],
    const FSEventStreamEventId ids[]) {
    (void)stream;
    replay_context *ctx = raw;
    const char **names = paths;
    const uint32_t unsafe = kFSEventStreamEventFlagMustScanSubDirs |
        kFSEventStreamEventFlagUserDropped | kFSEventStreamEventFlagKernelDropped |
        kFSEventStreamEventFlagEventIdsWrapped | kFSEventStreamEventFlagRootChanged |
        kFSEventStreamEventFlagMount | kFSEventStreamEventFlagUnmount;
    for (size_t i = 0; i < count; i++) {
        if (flags[i] & kFSEventStreamEventFlagHistoryDone) {
            ctx->done = 1;
            dispatch_semaphore_signal(ctx->history);
            continue;
        }
        // A stream may include its starting event. It was already consumed
        // when the checkpoint was committed. Do not replay it indefinitely.
        if (ids[i] <= ctx->since) continue;
        if ((flags[i] & unsafe) || !names[i] || ids[i] < ctx->last) {
            ctx->bad = 1;
            continue;
        }
        ctx->last = ids[i];
        if (ctx->callback) {
            // Device-relative streams may return paths relative to the mount.
            // Normalize them before the caller checks the root boundary.
            char full[PATH_MAX];
            const char *name = names[i];
            if (strcmp(ctx->mount, "/") && !prefix_path(name, ctx->mount)) {
                if (*name == '/') name++;
                if (snprintf(full, sizeof(full), "%s/%s", ctx->mount, name) >= (int)sizeof(full)) {
                    ctx->bad = 1;
                    continue;
                }
                name = full;
            } else if (*name != '/') {
                if (snprintf(full, sizeof(full), "/%s", name) >= (int)sizeof(full)) {
                    ctx->bad = 1;
                    continue;
                }
                name = full;
            }
            ctx->callback(ctx->context, name, flags[i]);
        }
    }
}

static void barrier(void *unused) { (void)unused; }

// Returns 1 when a full reconciliation is required, 0 on success.
int veliqo_event_replay(const char *path, const veliqo_event_cursor *old,
    veliqo_event_callback callback, void *context, veliqo_event_cursor *out,
    char *physical_out, size_t capacity) {
    char physical[PATH_MAX], mount[PATH_MAX];
    dev_t device;
    if (identify(path, out, physical, mount, &device) ||
        memcmp(old->uuid, out->uuid, 16) || memcmp(old->boot, out->boot, 64) ||
        old->device != out->device || old->root_inode != out->root_inode ||
        !old->event_id || old->event_id == kFSEventStreamEventIdSinceNow ||
        strlen(physical) >= capacity) return 1;
    const char *relative = physical + strlen(mount);
    if (!strcmp(mount, "/")) relative = physical + 1;
    if (*relative == '/') relative++;
    CFStringRef name = CFStringCreateWithFileSystemRepresentation(NULL, relative);
    if (!name) return 1;
    const void *values[] = {name};
    CFArrayRef paths = CFArrayCreate(NULL, values, 1, &kCFTypeArrayCallBacks);
    CFRelease(name);
    if (!paths) return 1;
    dispatch_queue_t queue = dispatch_queue_create("dev.veliqo.event-replay", DISPATCH_QUEUE_SERIAL);
    dispatch_semaphore_t history = dispatch_semaphore_create(0);
    replay_context ctx = {history, callback, context, old->event_id, old->event_id, mount, 0, 0};
    FSEventStreamContext stream_context = {0, &ctx, NULL, NULL, NULL};
    FSEventStreamRef stream = FSEventStreamCreateRelativeToDevice(NULL, receive_events,
        &stream_context, device, paths, old->event_id, 0.1,
        kFSEventStreamCreateFlagFileEvents | kFSEventStreamCreateFlagWatchRoot |
        kFSEventStreamCreateFlagNoDefer);
    CFRelease(paths);
    if (!stream) { dispatch_release(history); dispatch_release(queue); return 1; }
    FSEventStreamSetDispatchQueue(stream, queue);
    int started = FSEventStreamStart(stream);
    int timeout = 1;
    if (started) {
        timeout = dispatch_semaphore_wait(history, dispatch_time(DISPATCH_TIME_NOW, 10 * NSEC_PER_SEC)) != 0;
        if (!timeout) FSEventStreamFlushSync(stream);
        FSEventStreamStop(stream);
    }
    FSEventStreamInvalidate(stream);
    dispatch_sync_f(queue, NULL, barrier);
    FSEventStreamRelease(stream);
    dispatch_release(history);
    dispatch_release(queue);
    if (!started || timeout || !ctx.done || ctx.bad) return 1;
    veliqo_event_cursor check;
    char physical_check[PATH_MAX], mount_check[PATH_MAX];
    dev_t device_check;
    if (identify(path, &check, physical_check, mount_check, &device_check) ||
        memcmp(check.uuid, out->uuid, 16) || memcmp(check.boot, out->boot, 64) ||
        check.device != out->device || check.root_inode != out->root_inode ||
        strcmp(physical_check, physical)) return 1;
    out->event_id = ctx.last;
    strlcpy(physical_out, physical, capacity);
    return 0;
}

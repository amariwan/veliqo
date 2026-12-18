#import <Foundation/Foundation.h>
#include <mach/mach.h>
#include <mach/host_info.h>
#include <mach/vm_statistics.h>
#include <stdint.h>

// Inactive pages are reclaimable; purgeable pages can overlap them. Query
// host statistics rather than relying on optional vm.page_* sysctls.
int veliqo_macos_reclaimable_memory(uint64_t *bytes) {
    if (bytes == NULL) return 0;
    host_t host = mach_host_self();
    vm_statistics64_data_t stats = {0};
    mach_msg_type_number_t count = HOST_VM_INFO64_COUNT;
    vm_size_t page_size = 0;
    kern_return_t pages = host_page_size(host, &page_size);
    kern_return_t result = host_statistics64(host, HOST_VM_INFO64,
        (host_info64_t)&stats, &count);
    mach_port_deallocate(mach_task_self(), host);
    if (pages != KERN_SUCCESS || result != KERN_SUCCESS || page_size == 0) return 0;
    uint64_t reclaimable = (uint64_t)stats.free_count + stats.inactive_count;
    if (reclaimable > UINT64_MAX / page_size) return 0;
    *bytes = reclaimable * page_size;
    return 1;
}

// Copy scalar values only; no Objective-C objects cross the Rust boundary.
int veliqo_macos_thermal_state(void) {
    @autoreleasepool {
        if (@available(macOS 10.10.3, *)) {
            return (int)[NSProcessInfo processInfo].thermalState;
        }
        return -1;
    }
}

int veliqo_macos_low_power_mode(void) {
    @autoreleasepool {
        if (@available(macOS 12.0, *)) {
            return [NSProcessInfo processInfo].isLowPowerModeEnabled ? 1 : 0;
        }
        return -1;
    }
}

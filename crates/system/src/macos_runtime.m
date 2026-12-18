#import <AppKit/AppKit.h>
#include <IOKit/ps/IOPowerSources.h>
#include <IOKit/ps/IOPSKeys.h>
#include <IOKit/IOKitLib.h>
#include <IOKit/storage/IOBlockStorageDriver.h>
#include <mach/mach.h>
#include <libproc.h>
#include <stdint.h>

// All output buffers are owned by the caller. Missing signals return 0.
int veliqo_runtime_cpu(uint32_t *ticks) {
    host_cpu_load_info_data_t info;
    mach_msg_type_number_t count = HOST_CPU_LOAD_INFO_COUNT;
    host_t host = mach_host_self();
    kern_return_t result = host_statistics(host, HOST_CPU_LOAD_INFO,
        (host_info_t)&info, &count);
    mach_port_deallocate(mach_task_self(), host);
    if (result != KERN_SUCCESS || count != HOST_CPU_LOAD_INFO_COUNT) return 0;
    for (int i = 0; i < CPU_STATE_MAX; i++) ticks[i] = info.cpu_ticks[i];
    return 1;
}

int veliqo_runtime_battery(void) {
    CFTypeRef info = IOPSCopyPowerSourcesInfo();
    if (!info) return -1;
    CFStringRef source = IOPSGetProvidingPowerSourceType(info);
    int result = !source ? -1 : CFEqual(source, CFSTR(kIOPSBatteryPowerValue)) ? 1 :
        CFEqual(source, CFSTR(kIOPSACPowerValue)) ? 0 : -1;
    CFRelease(info);
    return result;
}

// The frontmost application's CPU time is an advisory workload signal.
int veliqo_runtime_foreground(int *pid, uint64_t *nanoseconds) {
    @autoreleasepool {
        NSRunningApplication *app = NSWorkspace.sharedWorkspace.frontmostApplication;
        if (!app || app.processIdentifier <= 0) return 0;
        struct rusage_info_v2 info = {0};
        if (proc_pid_rusage(app.processIdentifier, RUSAGE_INFO_V2,
                            (rusage_info_t *)&info) != 0) return 0;
        *pid = app.processIdentifier;
        *nanoseconds = info.ri_user_time + info.ri_system_time;
        return 1;
    }
}

struct runtime_device { uint64_t id, read_bytes, written_bytes; };
int veliqo_runtime_devices(struct runtime_device *out, int capacity) {
    io_iterator_t iter = IO_OBJECT_NULL;
    if (IOServiceGetMatchingServices(kIOMainPortDefault,
            IOServiceMatching("IOBlockStorageDriver"), &iter) != KERN_SUCCESS) return -1;
    int count = 0;
    io_service_t service;
    while ((service = IOIteratorNext(iter))) {
        uint64_t id = 0, read = 0, written = 0;
        CFTypeRef stats = IORegistryEntryCreateCFProperty(service,
            CFSTR(kIOBlockStorageDriverStatisticsKey), kCFAllocatorDefault, 0);
        if (stats && CFGetTypeID(stats) == CFDictionaryGetTypeID() &&
            IORegistryEntryGetRegistryEntryID(service, &id) == KERN_SUCCESS) {
            CFTypeRef r = CFDictionaryGetValue((CFDictionaryRef)stats,
                CFSTR(kIOBlockStorageDriverStatisticsBytesReadKey));
            CFTypeRef w = CFDictionaryGetValue((CFDictionaryRef)stats,
                CFSTR(kIOBlockStorageDriverStatisticsBytesWrittenKey));
            if (r && w && CFGetTypeID(r) == CFNumberGetTypeID() &&
                CFGetTypeID(w) == CFNumberGetTypeID() &&
                CFNumberGetValue((CFNumberRef)r, kCFNumberSInt64Type, &read) &&
                CFNumberGetValue((CFNumberRef)w, kCFNumberSInt64Type, &written)) {
                if (count < capacity) out[count] = (struct runtime_device){id, read, written};
                count++;
            }
        }
        if (stats) CFRelease(stats);
        IOObjectRelease(service);
    }
    IOObjectRelease(iter);
    return count > capacity ? -1 : count;
}

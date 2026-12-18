#include <libproc.h>
#include <sys/resource.h>
#include <unistd.h>
#include <stdint.h>
#include <IOKit/IOKitLib.h>
#include <IOKit/storage/IOBlockStorageDriver.h>
#include <CoreFoundation/CoreFoundation.h>

int veliqo_process_disk_writes(uint64_t *value) {
    struct rusage_info_v2 info = {0};
    if (proc_pid_rusage(getpid(), RUSAGE_INFO_V2, (rusage_info_t *)&info) != 0)
        return 0;
    *value = info.ri_diskio_byteswritten;
    return 1;
}

// Read host writes at each block driver. Registry IDs prevent subtracting
// counters from different devices after hotplug. These are not NAND writes.
struct veliqo_device_counter { uint64_t id; uint64_t bytes; };
int veliqo_device_counters(struct veliqo_device_counter *out, int capacity) {
    io_iterator_t iter = IO_OBJECT_NULL;
    if (IOServiceGetMatchingServices(kIOMainPortDefault,
            IOServiceMatching("IOBlockStorageDriver"), &iter) != KERN_SUCCESS)
        return -1;
    int count = 0;
    io_service_t service;
    while ((service = IOIteratorNext(iter))) {
        uint64_t id = 0, bytes = 0;
        CFTypeRef stats = IORegistryEntryCreateCFProperty(service,
            CFSTR(kIOBlockStorageDriverStatisticsKey), kCFAllocatorDefault, 0);
        if (stats && CFGetTypeID(stats) == CFDictionaryGetTypeID() &&
            IORegistryEntryGetRegistryEntryID(service, &id) == KERN_SUCCESS) {
            CFTypeRef number = CFDictionaryGetValue((CFDictionaryRef)stats,
                CFSTR(kIOBlockStorageDriverStatisticsBytesWrittenKey));
            if (number && CFGetTypeID(number) == CFNumberGetTypeID() &&
                CFNumberGetValue((CFNumberRef)number, kCFNumberSInt64Type, &bytes)) {
                if (count < capacity) {
                    out[count].id = id;
                    out[count].bytes = bytes;
                }
                count++;
            }
        }
        if (stats) CFRelease(stats);
        IOObjectRelease(service);
    }
    IOObjectRelease(iter);
    return count > capacity ? -1 : count;
}

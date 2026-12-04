#include <inttypes.h>
#include <libproc.h>
#include <mach/mach_time.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/resource.h>
#include <time.h>

static mach_timebase_info_data_t cpu_timebase;

static uint64_t cpu_nanoseconds(uint64_t ticks) {
    return (uint64_t)((__uint128_t)ticks * cpu_timebase.numer / cpu_timebase.denom);
}

static void sample_children(pid_t parent, uint64_t timestamp) {
    pid_t children[128];
    const int bytes = proc_listpids(PROC_PPID_ONLY, (uint32_t)parent, children, sizeof(children));
    if (bytes == (int)sizeof(children)) {
        fprintf(stderr, "process list may be truncated for PID %d\n", parent);
    }
    for (int index = 0; index < bytes / (int)sizeof(pid_t); index++) {
        const pid_t child = children[index];
        struct rusage_info_v4 usage;
        if (child <= 0 || proc_pid_rusage(child, RUSAGE_INFO_V4, (rusage_info_t *)&usage) != 0) {
            continue;
        }
        printf("%" PRIu64 "\t%d\t%d\t%" PRIu64 "\t%" PRIu64 "\t%" PRIu64
               "\t%" PRIu64 "\t%" PRIu64 "\n",
               timestamp, child, parent, usage.ri_resident_size, usage.ri_phys_footprint,
               usage.ri_lifetime_max_phys_footprint, cpu_nanoseconds(usage.ri_user_time),
               cpu_nanoseconds(usage.ri_system_time));
        sample_children(child, timestamp);
    }
}

int main(int argc, char **argv) {
    const int root = argc == 4 ? atoi(argv[1]) : 0;
    const int interval_ms = argc == 4 ? atoi(argv[2]) : 0;
    const int limit_seconds = argc == 4 ? atoi(argv[3]) : 0;
    if (root <= 0 || interval_ms < 25 || limit_seconds <= 0) {
        fprintf(stderr, "usage: workspace-memory-sample PID INTERVAL_MS SECONDS\n");
        return 2;
    }
    if (mach_timebase_info(&cpu_timebase) != KERN_SUCCESS) {
        fprintf(stderr, "unable to read the Mach CPU timebase\n");
        return 1;
    }
    const uint64_t end = clock_gettime_nsec_np(CLOCK_UPTIME_RAW) +
                         (uint64_t)limit_seconds * 1000000000;
    const struct timespec delay = {interval_ms / 1000, (interval_ms % 1000) * 1000000};
    uint64_t identity = 0;
    setvbuf(stdout, NULL, _IOLBF, 0);
    puts("uptime_ns\tpid\tparent_pid\trss_bytes\tphys_footprint_bytes\tlifetime_peak_phys_bytes\tuser_cpu_ns\tsystem_cpu_ns");
    while (clock_gettime_nsec_np(CLOCK_UPTIME_RAW) < end) {
        const uint64_t timestamp = clock_gettime_nsec_np(CLOCK_UPTIME_RAW);
        struct rusage_info_v4 usage;
        if (proc_pid_rusage(root, RUSAGE_INFO_V4, (rusage_info_t *)&usage) != 0) {
            if (identity == 0) {
                perror("proc_pid_rusage");
                return 1;
            }
            return 0;
        }
        if (identity != 0 && identity != usage.ri_proc_start_abstime) {
            fprintf(stderr, "root PID was reused\n");
            return 1;
        }
        identity = usage.ri_proc_start_abstime;
        printf("%" PRIu64 "\t%d\t0\t%" PRIu64 "\t%" PRIu64 "\t%" PRIu64
               "\t%" PRIu64 "\t%" PRIu64 "\n",
               timestamp, root, usage.ri_resident_size, usage.ri_phys_footprint,
               usage.ri_lifetime_max_phys_footprint, cpu_nanoseconds(usage.ri_user_time),
               cpu_nanoseconds(usage.ri_system_time));
        sample_children(root, timestamp);
        nanosleep(&delay, NULL);
    }
    return 0;
}

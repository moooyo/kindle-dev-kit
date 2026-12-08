/* Dump page-cache-resident executable (.text PT_LOAD) file byte ranges of an
 * ELF32/ELF64 binary via mincore(2) for real-device cold-start symbol tracing.
 *
 * Output format (stdout):
 *   # mincore_dump exe=<path> page_size=<N> text_bytes=<N> resident_bytes=<N> resident_pages=<N>
 *   <file_offset_hex> <len_hex>
 *
 * Built as a static ARMv7 musl binary for physical Kindle Scribe / KPW6 capture.
 */
#define _GNU_SOURCE
#include <elf.h>
#include <errno.h>
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <unistd.h>

struct exec_seg {
    uint64_t offset;
    uint64_t filesz;
};

static int parse_exec_segments(int fd, uint64_t file_size,
                               struct exec_seg *out, size_t cap, size_t *count_out) {
    unsigned char ident[EI_NIDENT];
    if (pread(fd, ident, sizeof(ident), 0) != (ssize_t)sizeof(ident)) {
        return -1;
    }
    if (ident[0] != ELFMAG0 || ident[1] != ELFMAG1 ||
        ident[2] != ELFMAG2 || ident[3] != ELFMAG3) {
        return -1;
    }

    size_t n = 0;
    if (ident[EI_CLASS] == ELFCLASS32) {
        Elf32_Ehdr eh;
        if (pread(fd, &eh, sizeof(eh), 0) != (ssize_t)sizeof(eh)) return -1;
        for (uint16_t i = 0; i < eh.e_phnum; ++i) {
            Elf32_Phdr ph;
            off_t pos = (off_t)eh.e_phoff + (off_t)i * (off_t)eh.e_phentsize;
            if (pread(fd, &ph, sizeof(ph), pos) != (ssize_t)sizeof(ph)) return -1;
            if (ph.p_type == PT_LOAD && (ph.p_flags & PF_X) != 0 && ph.p_filesz > 0) {
                uint64_t off = ph.p_offset;
                uint64_t sz = ph.p_filesz;
                if (off < file_size) {
                    if (off + sz > file_size) sz = file_size - off;
                    if (n < cap) {
                        out[n].offset = off;
                        out[n].filesz = sz;
                        ++n;
                    }
                }
            }
        }
    } else if (ident[EI_CLASS] == ELFCLASS64) {
        Elf64_Ehdr eh;
        if (pread(fd, &eh, sizeof(eh), 0) != (ssize_t)sizeof(eh)) return -1;
        for (uint16_t i = 0; i < eh.e_phnum; ++i) {
            Elf64_Phdr ph;
            off_t pos = (off_t)eh.e_phoff + (off_t)i * (off_t)eh.e_phentsize;
            if (pread(fd, &ph, sizeof(ph), pos) != (ssize_t)sizeof(ph)) return -1;
            if (ph.p_type == PT_LOAD && (ph.p_flags & PF_X) != 0 && ph.p_filesz > 0) {
                uint64_t off = ph.p_offset;
                uint64_t sz = ph.p_filesz;
                if (off < file_size) {
                    if (off + sz > file_size) sz = file_size - off;
                    if (n < cap) {
                        out[n].offset = off;
                        out[n].filesz = sz;
                        ++n;
                    }
                }
            }
        }
    } else {
        return -1;
    }
    *count_out = n;
    return 0;
}

int main(int argc, char **argv) {
    if (argc != 2) {
        fprintf(stderr, "usage: %s <elf-path>\n", argv[0]);
        return 64;
    }
    const char *path = argv[1];
    int fd = open(path, O_RDONLY | O_CLOEXEC);
    if (fd < 0) {
        perror("open");
        return 2;
    }
    struct stat st;
    if (fstat(fd, &st) != 0 || !S_ISREG(st.st_mode) || st.st_size <= 0) {
        fprintf(stderr, "mincore_dump: invalid regular file: %s\n", path);
        close(fd);
        return 2;
    }
    uint64_t file_size = (uint64_t)st.st_size;
    long page_sz_l = sysconf(_SC_PAGESIZE);
    uint64_t page_sz = (page_sz_l > 0) ? (uint64_t)page_sz_l : 4096ULL;

    struct exec_seg segs[16];
    size_t seg_count = 0;
    if (parse_exec_segments(fd, file_size, segs, 16, &seg_count) != 0 || seg_count == 0) {
        fprintf(stderr, "mincore_dump: no executable PT_LOAD segments in %s\n", path);
        close(fd);
        return 3;
    }

    uint64_t total_text_bytes = 0;
    uint64_t total_res_bytes = 0;
    uint64_t total_res_pages = 0;

    /* Collect runs first so summary header prints at top cleanly. */
    size_t run_cap = 1024;
    size_t run_cnt = 0;
    struct exec_seg *runs = (struct exec_seg *)malloc(run_cap * sizeof(*runs));
    if (!runs) {
        close(fd);
        return 4;
    }

    for (size_t s = 0; s < seg_count; ++s) {
        uint64_t map_off = segs[s].offset & ~(page_sz - 1ULL);
        uint64_t seg_end = segs[s].offset + segs[s].filesz;
        uint64_t map_len = seg_end - map_off;
        total_text_bytes += segs[s].filesz;

        void *addr = mmap(NULL, (size_t)map_len, PROT_READ, MAP_SHARED, fd, (off_t)map_off);
        if (addr == MAP_FAILED) {
            perror("mmap");
            free(runs);
            close(fd);
            return 5;
        }
        size_t npages = (size_t)((map_len + page_sz - 1ULL) / page_sz);
        unsigned char *vec = (unsigned char *)calloc(npages, 1);
        if (!vec) {
            munmap(addr, (size_t)map_len);
            free(runs);
            close(fd);
            return 4;
        }
        if (mincore(addr, (size_t)map_len, vec) != 0) {
            perror("mincore");
            free(vec);
            munmap(addr, (size_t)map_len);
            free(runs);
            close(fd);
            return 6;
        }

        size_t i = 0;
        while (i < npages) {
            if ((vec[i] & 1U) == 0U) {
                ++i;
                continue;
            }
            size_t start_i = i;
            while (i < npages && (vec[i] & 1U) != 0U) {
                ++i;
            }
            uint64_t r_off = map_off + (uint64_t)start_i * page_sz;
            uint64_t r_end = map_off + (uint64_t)i * page_sz;
            if (r_off < segs[s].offset) r_off = segs[s].offset;
            if (r_end > seg_end) r_end = seg_end;
            if (r_end > r_off) {
                if (run_cnt == run_cap) {
                    run_cap *= 2;
                    struct exec_seg *next = (struct exec_seg *)realloc(runs, run_cap * sizeof(*runs));
                    if (!next) {
                        free(vec);
                        munmap(addr, (size_t)map_len);
                        free(runs);
                        close(fd);
                        return 4;
                    }
                    runs = next;
                }
                runs[run_cnt].offset = r_off;
                runs[run_cnt].filesz = r_end - r_off;
                ++run_cnt;
                total_res_bytes += (r_end - r_off);
                total_res_pages += (uint64_t)(i - start_i);
            }
        }

        free(vec);
        munmap(addr, (size_t)map_len);
    }

    printf("# mincore_dump exe=%s page_size=%llu text_bytes=%llu resident_bytes=%llu resident_pages=%llu runs=%zu\n",
           path,
           (unsigned long long)page_sz,
           (unsigned long long)total_text_bytes,
           (unsigned long long)total_res_bytes,
           (unsigned long long)total_res_pages,
           run_cnt);
    for (size_t r = 0; r < run_cnt; ++r) {
        printf("%llx %llx\n",
               (unsigned long long)runs[r].offset,
               (unsigned long long)runs[r].filesz);
    }

    free(runs);
    close(fd);
    return 0;
}

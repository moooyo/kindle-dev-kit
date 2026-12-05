/* Shared three-bucket `.rodata` isolation fragment for ARMv7 Kindle builds.
 *
 * Keeps startup-hot embedded assets ahead of `.rodata` and isolates multi-megabyte
 * cold assets (full CJK/serif fonts, Pinyin dictionary, demo imagery) at the tail
 * inside the existing read-only LOAD segment (zero extra ELF program headers) so
 * Linux mmap readahead and cold `hot-pages` recording skip them.
 *
 * Accepts both `.rodata.cold_deferred` (Aidoku / BiliComics) and
 * `.cold_deferred_rodata` (WeRead) section names.
 */
SECTIONS {
  .rodata.startup_hot : {
    *(.rodata.startup_hot .rodata.startup_hot.*)
  }
} INSERT BEFORE .rodata;

SECTIONS {
  .rodata.cold_deferred : {
    *(.rodata.cold_deferred .rodata.cold_deferred.*)
    *(.cold_deferred_rodata .cold_deferred_rodata.*)
  }
} INSERT AFTER .rodata;

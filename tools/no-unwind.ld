/* Strata aborts on a panic, so the 1.2 MB of tables for unwinding the stack are never read. */
SECTIONS { /DISCARD/ : { *(.eh_frame) *(.eh_frame_hdr) } } INSERT AFTER .text;

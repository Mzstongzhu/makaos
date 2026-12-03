/* MAKAOS kernel linker script.
 *
 * Limine loads the kernel at 0xffffffff80000000 (top 2 GiB of the canonical
 * address space). We build a non-PIE kernel with that fixed address.
 *
 * Facts this script encodes, all taken from Limine 12.11.3's own
 * `common/protos/limine.c`:
 *
 *  1. Limine computes `image_size_before_bss` while loading the ELF. Its
 *     request scanner walks only the bytes before that point, so every
 *     structure Limine must find (base revision tag, request pointer table,
 *     request structs) has to live in file-backed memory *before* .bss.
 *
 *  2. With base revision 0, Limine loads the ELF section named
 *     `.limine_reqs` and walks it as a NULL-terminated array of pointers.
 *     The section must therefore exist under exactly that name.
 *
 *  3. ELF segments with different permissions must not share a 4096-byte
 *     page, or Limine refuses the kernel with "PHDRs with different
 *     permissions sharing the same memory page".
 */
ENTRY(_start)

SECTIONS
{
    . = 0xffffffff80000000;

    /* Executable code (R+X). */
    .text : ALIGN(4096)
    {
        KEEP(*(.text.entry))
        *(.text .text.*)
    }

    /* Read-only data (R). */
    .rodata : ALIGN(4096)
    {
        *(.rodata .rodata.*)
    }

    /* Writable data (R+W).
     *
     * The GOT is folded in here: as its own section it would start mid-page
     * right after .rodata and trip rule (3).
     *
     * The base-revision tag also lives here: Limine scans for it, and it must
     * sit inside the file-backed image. */
    .data : ALIGN(4096)
    {
        *(.data .data.*)
        *(.got .got.*)
        *(.got.plt .got.plt.*)
        . = ALIGN(8);
        /* The whole Limine request block, kept in source order. */
        __limine_requests_start = .;
        KEEP(*(.limine_requests))
        __limine_requests_end = .;
    }

    /* Limine request pointer table: addresses of the request structs,
     * terminated by a null entry. Loaded by name, so it keeps its own
     * section -- but it still sits before .bss so Limine can reach it. */
    /* The pointer table Limine walks when base revision == 0. It is loaded by
     * name, so the section must exist; its entries point at the requests in
     * .data. */
    .limine_reqs : ALIGN(8)
    {
        __limine_reqs_start = .;
        QUAD(FRAMEBUFFER_REQUEST)
        QUAD(MEMMAP_REQUEST)
        QUAD(EXEC_ADDRESS_REQUEST)
        QUAD(0)
        __limine_reqs_end = .;
    }

    /* Zero-initialised data (R+W, not file-backed). Everything Limine needs
     * is placed before this point. */
    .bss : ALIGN(4096)
    {
        *(.bss .bss.*)
        *(COMMON)
    }

    /DISCARD/ :
    {
        *(.comment)
        *(.note .note.*)
        *(.eh_frame .eh_frame_hdr)
    }
}

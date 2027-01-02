#include "overrides.h"

/* Nintendo's streaming LZ10/LZ11 decompressor (CXReadUncompLZ), recovered
   from Kid Icarus: Uprising (USA) at 0x0010C424, with its header helper
   at 0x00129640 inlined.

   The original inner back-reference loop reloads and stores fields of the
   context struct at [r4] seven times per output byte, causing background
   chapter decompression (thread6) during the Fiend's Cauldron Move Out
   animation to saturate the emulated CPU at ~15 ms/frame on the host.
   Keeping the context fields in local variables removes those redundant
   guest memory translations while preserving exact streaming semantics. */

static uint32_t read_lz_header(
    Context *ctx,
    uint8_t *header_size,
    int32_t *dest_count,
    uint32_t src,
    uint32_t len,
    int32_t force_dest_count
) {
    uint32_t read_cnt = 0;
    while (*header_size > 0) {
        (*header_size)--;
        if (*header_size <= 3) {
            uint8_t b = mem_read8(ctx, src);
            *dest_count |= (int32_t)((uint32_t)b << ((3u - *header_size) * 8u));
        } else if (*header_size <= 6) {
            uint8_t b = mem_read8(ctx, src);
            *dest_count |= (int32_t)((uint32_t)b << ((6u - *header_size) * 8u));
        }
        src++;
        read_cnt++;
        if (*header_size == 4 && *dest_count > 0) {
            *header_size = 0;
        }
        len--;
        if (len == 0) {
            if (*header_size != 0)
                return read_cnt;
            break;
        }
    }
    if (force_dest_count > 0 && *dest_count > force_dest_count) {
        *dest_count = force_dest_count;
    }
    return read_cnt;
}

/* int32_t CXReadUncompLZ(CXUncompContextLZ *context, const void *data, u32 len)
   Context layout (21 bytes):
     +0x00 u32 destp
     +0x04 i32 destCount
     +0x08 i32 forceDestCount
     +0x0C i32 length
     +0x10 u8  lengthFlg
     +0x11 u8  flags
     +0x12 u8  flagIndex
     +0x13 u8  headerSize
     +0x14 u8  exFormat */
RECOMP_OVERRIDE(0x0010C424) {
    BUDGET_ATOMIC(0x0010C424, 16);

    uint32_t ctx_addr = ctx->r[0];
    uint32_t data = ctx->r[1];
    uint32_t len = ctx->r[2];

    uint32_t destp = mem_read32(ctx, ctx_addr + 0x00);
    int32_t dest_count = (int32_t)mem_read32(ctx, ctx_addr + 0x04);
    int32_t force_dest_count = (int32_t)mem_read32(ctx, ctx_addr + 0x08);
    int32_t length = (int32_t)mem_read32(ctx, ctx_addr + 0x0C);
    uint8_t length_flg = mem_read8(ctx, ctx_addr + 0x10);
    uint8_t flags = mem_read8(ctx, ctx_addr + 0x11);
    uint8_t flag_index = mem_read8(ctx, ctx_addr + 0x12);
    uint8_t header_size = mem_read8(ctx, ctx_addr + 0x13);
    uint8_t ex_format = mem_read8(ctx, ctx_addr + 0x14);

    uint32_t bytes_out = 0;
    int32_t result = 0;

    if (header_size > 0) {
        if (header_size == 8) {
            uint8_t type_byte = mem_read8(ctx, data);
            if ((type_byte & 0xF0u) != 0x10u) {
                result = -1;
                goto done;
            }
            ex_format = type_byte & 0x0Fu;
            if (ex_format != 0 && ex_format != 1) {
                result = -1;
                goto done;
            }
        }
        uint32_t read_cnt = read_lz_header(
            ctx, &header_size, &dest_count, data, len, force_dest_count
        );
        data += read_cnt;
        len -= read_cnt;
        if (len == 0) {
            result = (header_size == 0) ? dest_count : -1;
            goto done;
        }
    }

    while (dest_count > 0) {
        while (flag_index > 0) {
            if (len == 0) {
                result = dest_count;
                goto done;
            }
            if ((flags & 0x80u) == 0) {
                uint8_t b = mem_read8(ctx, data++);
                len--;
                mem_write8(ctx, destp++, b);
                dest_count--;
                bytes_out++;
            } else {
                while (length_flg > 0) {
                    length_flg = (uint8_t)(length_flg - 1);
                    if (ex_format == 0) {
                        length = (int32_t)mem_read8(ctx, data++) + 0x30;
                        length_flg = 0;
                    } else {
                        if (length_flg == 2) {
                            int32_t v = (int32_t)mem_read8(ctx, data++);
                            int32_t hi = v >> 4;
                            if (hi == 1) {
                                length = ((v & 0x0F) << 16) + 0x1110;
                            } else if (hi == 0) {
                                length = ((v & 0x0F) << 8) + 0x110;
                                length_flg = 1;
                            } else {
                                length = v + 0x10;
                                length_flg = 0;
                            }
                        } else if (length_flg == 1) {
                            length += (int32_t)((uint32_t)mem_read8(ctx, data++) << 8);
                        } else if (length_flg == 0) {
                            length += (int32_t)mem_read8(ctx, data++);
                        }
                    }
                    len--;
                    if (len == 0) {
                        result = dest_count;
                        goto done;
                    }
                }

                uint8_t low = mem_read8(ctx, data++);
                len--;
                int32_t copy_len = length >> 4;
                uint32_t disp = (((uint32_t)(length & 0x0F)) << 8) | (uint32_t)low;
                disp += 1u;
                length_flg = 3;
                length = copy_len;

                if (copy_len > dest_count) {
                    if (force_dest_count == 0) {
                        result = -4;
                        goto done;
                    }
                    copy_len = dest_count;
                    length = dest_count;
                }

                if (copy_len > 0) {
                    uint32_t n = (uint32_t)copy_len;
                    for (uint32_t i = 0; i < n; i++) {
                        uint8_t b = mem_read8(ctx, destp - disp);
                        mem_write8(ctx, destp, b);
                        destp++;
                    }
                    dest_count -= copy_len;
                    length = 0;
                    bytes_out += n;
                }
            }

            if (dest_count == 0) {
                goto finished;
            }
            flags = (uint8_t)(flags << 1);
            flag_index--;
        }

        if (len == 0) {
            result = dest_count;
            goto done;
        }
        flags = mem_read8(ctx, data++);
        len--;
        flag_index = 8;
    }

finished:
    if (force_dest_count == 0 && len > 32) {
        result = -3;
    } else {
        result = 0;
    }

done:
    mem_write32(ctx, ctx_addr + 0x00, destp);
    mem_write32(ctx, ctx_addr + 0x04, (uint32_t)dest_count);
    mem_write32(ctx, ctx_addr + 0x0C, (uint32_t)length);
    mem_write8(ctx, ctx_addr + 0x10, length_flg);
    mem_write8(ctx, ctx_addr + 0x11, flags);
    mem_write8(ctx, ctx_addr + 0x12, flag_index);
    mem_write8(ctx, ctx_addr + 0x13, header_size);
    mem_write8(ctx, ctx_addr + 0x14, ex_format);

    if (bytes_out > 0) {
        uint32_t charge = bytes_out > 0x1000000u ? 0x1000000u : bytes_out;
        BUDGET_LEFT -= (int32_t)charge;
    }
    ctx->r[0] = (uint32_t)result;
    RETURN_TO(ctx->r[14]);
}

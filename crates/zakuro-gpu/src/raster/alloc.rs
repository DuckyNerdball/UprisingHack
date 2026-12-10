//! Pooled Vulkan `DeviceMemory` sub-allocator.
//!
//! Vulkan drivers commonly cap total `vkAllocateMemory` objects (often at 4096)
//! and stall on frequent per-resource allocations. This allocator groups
//! small-to-medium images and buffers into fixed-size `vkDeviceMemory` blocks
//! separated by `(memory_type_index, linear)` so buffers and optimal-tiling
//! images never share a block (`bufferImageGranularity` safe by construction).
//! Oversized resources (e.g. 64 MiB staging rings) fall back to dedicated
//! allocations.

use std::collections::HashMap;

use ash::vk;

/// Default size of a pooled `DEVICE_LOCAL` block (32 MiB).
const DEVICE_BLOCK_SIZE: u64 = 32 << 20;
/// Default size of a pooled `HOST_VISIBLE` block (16 MiB).
const HOST_BLOCK_SIZE: u64 = 16 << 20;

/// Live Vulkan allocator statistics, for diagnostics and tests.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AllocStats {
    /// Total live `vkDeviceMemory` objects (pooled blocks + dedicated).
    pub vk_allocations: usize,
    /// Number of live pooled blocks.
    pub pool_blocks: usize,
    /// Total bytes reserved across all pooled blocks.
    pub pool_bytes: u64,
    /// Bytes currently sub-allocated inside pooled blocks.
    pub pool_used_bytes: u64,
    /// Bytes held in dedicated `vkDeviceMemory` allocations.
    pub dedicated_bytes: u64,
    /// High-water mark of `pool_used_bytes + dedicated_bytes`.
    pub peak_bytes: u64,
}

impl AllocStats {
    pub fn total_used_bytes(self) -> u64 {
        self.pool_used_bytes + self.dedicated_bytes
    }
}

/// Handle returned for every sub-allocated or dedicated Vulkan memory region.
#[derive(Clone, Copy)]
pub(super) struct Allocation {
    pub(super) memory: vk::DeviceMemory,
    pub(super) offset: u64,
    pub(super) size: u64,
    pub(super) mapped: *mut u8,
    pub(super) flags: vk::MemoryPropertyFlags,
    pool: Option<PoolLocation>,
}

#[derive(Debug, Clone, Copy)]
struct PoolLocation {
    key: PoolKey,
    block_id: u64,
    /// Total block size, used to clamp non-coherent flush/invalidate ranges.
    block_size: u64,
}

impl Allocation {
    pub(super) fn null() -> Self {
        Self {
            memory: vk::DeviceMemory::null(),
            offset: 0,
            size: 0,
            mapped: std::ptr::null_mut(),
            flags: vk::MemoryPropertyFlags::empty(),
            pool: None,
        }
    }

    pub(super) fn is_null(&self) -> bool {
        self.memory == vk::DeviceMemory::null()
    }

    pub(super) fn incoherent(&self) -> bool {
        !self.flags.contains(vk::MemoryPropertyFlags::HOST_COHERENT)
    }

    /// Returns a `MappedMemoryRange` aligned to `non_coherent_atom_size` covering this allocation.
    pub(super) fn mapped_range(&self, atom: u64) -> vk::MappedMemoryRange<'static> {
        if self.pool.is_none() {
            return vk::MappedMemoryRange::default()
                .memory(self.memory)
                .offset(0)
                .size(vk::WHOLE_SIZE);
        }
        let block_size = self.pool.unwrap().block_size;
        let atom = atom.max(1);
        let start = (self.offset / atom) * atom;
        let raw_end = self.offset.saturating_add(self.size);
        let aligned_end = raw_end.div_ceil(atom).saturating_mul(atom).min(block_size);
        let size = if aligned_end >= block_size {
            vk::WHOLE_SIZE
        } else {
            aligned_end.saturating_sub(start)
        };
        vk::MappedMemoryRange::default()
            .memory(self.memory)
            .offset(start)
            .size(size)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct PoolKey {
    type_index: u32,
    /// `true` for buffers (linear), `false` for optimal-tiling images.
    linear: bool,
    /// `true` when the block is persistently host-mapped.
    mapped: bool,
}

/// Pure free-list range allocator inside a single contiguous block.
#[derive(Debug, Clone)]
struct FreeList {
    size: u64,
    used: u64,
    /// Disjoint free `[offset, offset + len)` ranges, kept sorted by offset.
    free: Vec<(u64, u64)>,
}

impl FreeList {
    fn new(size: u64) -> Self {
        Self {
            size,
            used: 0,
            free: if size > 0 { vec![(0, size)] } else { Vec::new() },
        }
    }

    fn allocate(&mut self, size: u64, alignment: u64) -> Option<u64> {
        let size = size.max(1);
        let align = alignment.max(1);
        for index in 0..self.free.len() {
            let (start, len) = self.free[index];
            let end = start + len;
            let aligned = align_up(start, align)?;
            let alloc_end = aligned.checked_add(size)?;
            if alloc_end > end {
                continue;
            }
            let prefix = aligned - start;
            let suffix = end - alloc_end;
            match (prefix > 0, suffix > 0) {
                (false, false) => {
                    self.free.remove(index);
                }
                (true, false) => {
                    self.free[index] = (start, prefix);
                }
                (false, true) => {
                    self.free[index] = (alloc_end, suffix);
                }
                (true, true) => {
                    self.free[index] = (start, prefix);
                    self.free.insert(index + 1, (alloc_end, suffix));
                }
            }
            self.used += size;
            return Some(aligned);
        }
        None
    }

    fn free(&mut self, offset: u64, size: u64) {
        let size = size.max(1);
        debug_assert!(offset + size <= self.size);
        self.used = self.used.saturating_sub(size);
        let pos = self.free.partition_point(|&(start, _)| start < offset);
        self.free.insert(pos, (offset, size));
        // Coalesce with next range.
        if pos + 1 < self.free.len() && self.free[pos].0 + self.free[pos].1 == self.free[pos + 1].0 {
            self.free[pos].1 += self.free[pos + 1].1;
            self.free.remove(pos + 1);
        }
        // Coalesce with previous range.
        if pos > 0 && self.free[pos - 1].0 + self.free[pos - 1].1 == self.free[pos].0 {
            self.free[pos - 1].1 += self.free[pos].1;
            self.free.remove(pos);
        }
    }

    fn is_empty(&self) -> bool {
        self.used == 0
    }
}

struct Block {
    id: u64,
    memory: vk::DeviceMemory,
    flags: vk::MemoryPropertyFlags,
    mapped: *mut u8,
    list: FreeList,
}

pub(super) struct GpuAllocator {
    memory_types: vk::PhysicalDeviceMemoryProperties,
    atom_size: u64,
    pools: HashMap<PoolKey, Vec<Block>>,
    next_block_id: u64,
    stats: AllocStats,
}

// SAFETY: mapped pointers inside pooled blocks point into Vulkan DeviceMemory owned by this allocator
// and are only accessed through `&mut Hardware`.
unsafe impl Send for GpuAllocator {}

impl GpuAllocator {
    pub(super) fn new(memory_types: vk::PhysicalDeviceMemoryProperties, atom_size: u64) -> Self {
        Self {
            memory_types,
            atom_size: atom_size.max(1),
            pools: HashMap::new(),
            next_block_id: 1,
            stats: AllocStats::default(),
        }
    }

    pub(super) fn stats(&self) -> AllocStats {
        self.stats
    }

    fn find_memory_type(
        &self,
        type_bits: u32,
        required: vk::MemoryPropertyFlags,
    ) -> Result<(u32, vk::MemoryPropertyFlags), String> {
        let types = &self.memory_types.memory_types[..self.memory_types.memory_type_count as usize];
        let index = types
            .iter()
            .enumerate()
            .position(|(i, t)| type_bits & (1 << i) != 0 && t.property_flags.contains(required))
            .ok_or_else(|| "no memory type fits".to_owned())?;
        Ok((index as u32, types[index].property_flags))
    }

    fn block_size_for(&self, type_index: u32, host_visible: bool) -> u64 {
        let base = if host_visible { HOST_BLOCK_SIZE } else { DEVICE_BLOCK_SIZE };
        let heap_index = self.memory_types.memory_types[type_index as usize].heap_index as usize;
        let heap_size = self.memory_types.memory_heaps[heap_index].size;
        // Never request a single block larger than 1/8 of its heap on small GPUs.
        base.min((heap_size / 8).max(4 << 20))
    }

    /// Allocates memory matching `requirements` and `required` flags.
    /// `linear` must be `true` for buffers and `false` for optimal-tiling images.
    /// `map` persistently maps the backing `vkDeviceMemory` when `HOST_VISIBLE`.
    pub(super) fn allocate(
        &mut self,
        device: &ash::Device,
        requirements: vk::MemoryRequirements,
        required: vk::MemoryPropertyFlags,
        linear: bool,
        map: bool,
    ) -> Result<Allocation, String> {
        let (type_index, flags) = self.find_memory_type(requirements.memory_type_bits, required)?;
        let host_visible = map && flags.contains(vk::MemoryPropertyFlags::HOST_VISIBLE);
        let block_size = self.block_size_for(type_index, host_visible);
        let size = requirements.size.max(1);
        let alignment = if host_visible && !flags.contains(vk::MemoryPropertyFlags::HOST_COHERENT) {
            // Align incoherent sub-allocations to nonCoherentAtomSize so invalidating one buffer never aliases another.
            requirements.alignment.max(self.atom_size)
        } else {
            requirements.alignment.max(1)
        };

        if size > block_size / 2 {
            return self.allocate_dedicated(device, type_index, flags, size, host_visible);
        }

        let key = PoolKey { type_index, linear, mapped: host_visible };
        if let Some(blocks) = self.pools.get_mut(&key) {
            for block in blocks.iter_mut() {
                if let Some(offset) = block.list.allocate(size, alignment) {
                    self.stats.pool_used_bytes += size;
                    self.stats.peak_bytes = self.stats.peak_bytes.max(self.stats.total_used_bytes());
                    let mapped = if block.mapped.is_null() {
                        std::ptr::null_mut()
                    } else {
                        // SAFETY: block.mapped covers block.list.size bytes, and offset + size <= block.list.size.
                        unsafe { block.mapped.add(offset as usize) }
                    };
                    return Ok(Allocation {
                        memory: block.memory,
                        offset,
                        size,
                        mapped,
                        flags: block.flags,
                        pool: Some(PoolLocation {
                            key,
                            block_id: block.id,
                            block_size: block.list.size,
                        }),
                    });
                }
            }
        }

        // Need a new pooled block; fall back to dedicated if the driver refuses a full block.
        let new_block = match self.create_block(device, type_index, flags, block_size, host_visible) {
            Ok(block) => block,
            Err(_) => return self.allocate_dedicated(device, type_index, flags, size, host_visible),
        };
        let block_id = new_block.id;
        let block_total = new_block.list.size;
        let blocks = self.pools.entry(key).or_default();
        blocks.push(new_block);
        self.stats.vk_allocations += 1;
        self.stats.pool_blocks += 1;
        self.stats.pool_bytes += block_total;

        let block = blocks.last_mut().unwrap();
        let offset = block
            .list
            .allocate(size, alignment)
            .ok_or_else(|| "new memory block too small for allocation".to_owned())?;
        self.stats.pool_used_bytes += size;
        self.stats.peak_bytes = self.stats.peak_bytes.max(self.stats.total_used_bytes());
        let mapped = if block.mapped.is_null() {
            std::ptr::null_mut()
        } else {
            // SAFETY: block.mapped covers block_total bytes, and offset + size <= block_total.
            unsafe { block.mapped.add(offset as usize) }
        };
        Ok(Allocation {
            memory: block.memory,
            offset,
            size,
            mapped,
            flags: block.flags,
            pool: Some(PoolLocation {
                key,
                block_id,
                block_size: block_total,
            }),
        })
    }

    fn create_block(
        &mut self,
        device: &ash::Device,
        type_index: u32,
        flags: vk::MemoryPropertyFlags,
        size: u64,
        map: bool,
    ) -> Result<Block, String> {
        // SAFETY: type_index was validated against the device's physical memory properties.
        let memory = unsafe {
            device.allocate_memory(
                &vk::MemoryAllocateInfo::default()
                    .allocation_size(size)
                    .memory_type_index(type_index),
                None,
            )
        }
        .map_err(|e| format!("could not allocate memory, {e}"))?;
        let mapped = if map {
            match unsafe { device.map_memory(memory, 0, vk::WHOLE_SIZE, vk::MemoryMapFlags::empty()) } {
                Ok(ptr) => ptr as *mut u8,
                Err(e) => {
                    unsafe { device.free_memory(memory, None) };
                    return Err(format!("could not map memory, {e}"));
                }
            }
        } else {
            std::ptr::null_mut()
        };
        let id = self.next_block_id;
        self.next_block_id += 1;
        Ok(Block {
            id,
            memory,
            flags,
            mapped,
            list: FreeList::new(size),
        })
    }

    fn allocate_dedicated(
        &mut self,
        device: &ash::Device,
        type_index: u32,
        flags: vk::MemoryPropertyFlags,
        size: u64,
        map: bool,
    ) -> Result<Allocation, String> {
        // SAFETY: type_index was validated against the device's physical memory properties.
        let memory = unsafe {
            device.allocate_memory(
                &vk::MemoryAllocateInfo::default()
                    .allocation_size(size)
                    .memory_type_index(type_index),
                None,
            )
        }
        .map_err(|e| format!("could not allocate memory, {e}"))?;
        let mapped = if map {
            match unsafe { device.map_memory(memory, 0, vk::WHOLE_SIZE, vk::MemoryMapFlags::empty()) } {
                Ok(ptr) => ptr as *mut u8,
                Err(e) => {
                    unsafe { device.free_memory(memory, None) };
                    return Err(format!("could not map memory, {e}"));
                }
            }
        } else {
            std::ptr::null_mut()
        };
        self.stats.vk_allocations += 1;
        self.stats.dedicated_bytes += size;
        self.stats.peak_bytes = self.stats.peak_bytes.max(self.stats.total_used_bytes());
        Ok(Allocation {
            memory,
            offset: 0,
            size,
            mapped,
            flags,
            pool: None,
        })
    }

    /// Frees a sub-allocated or dedicated allocation. Caller must ensure the GPU is done using it.
    pub(super) fn free(&mut self, device: &ash::Device, alloc: Allocation) {
        if alloc.is_null() {
            return;
        }
        let Some(loc) = alloc.pool else {
            // SAFETY: caller guarantees the GPU has finished using this dedicated allocation.
            unsafe { device.free_memory(alloc.memory, None) };
            self.stats.vk_allocations = self.stats.vk_allocations.saturating_sub(1);
            self.stats.dedicated_bytes = self.stats.dedicated_bytes.saturating_sub(alloc.size);
            return;
        };

        let Some(blocks) = self.pools.get_mut(&loc.key) else {
            return;
        };
        let Some(pos) = blocks.iter().position(|b| b.id == loc.block_id) else {
            return;
        };
        blocks[pos].list.free(alloc.offset, alloc.size);
        self.stats.pool_used_bytes = self.stats.pool_used_bytes.saturating_sub(alloc.size);

        // Keep at most one completely empty block per pool to avoid churn while reclaiming peak spikes.
        if blocks[pos].list.is_empty() && blocks.iter().filter(|b| b.list.is_empty()).count() > 1 {
            let block = blocks.swap_remove(pos);
            // SAFETY: block has no live sub-allocations and GPU is done with all freed allocations.
            unsafe { device.free_memory(block.memory, None) };
            self.stats.vk_allocations = self.stats.vk_allocations.saturating_sub(1);
            self.stats.pool_blocks = self.stats.pool_blocks.saturating_sub(1);
            self.stats.pool_bytes = self.stats.pool_bytes.saturating_sub(block.list.size);
        }
    }

    /// Frees every remaining pooled `vkDeviceMemory` block on teardown.
    /// Caller must ensure `device_wait_idle` has completed and all live resources were destroyed.
    pub(super) fn destroy_all(&mut self, device: &ash::Device) {
        for blocks in self.pools.values_mut() {
            for block in blocks.drain(..) {
                // SAFETY: device is idle and Hardware is dropping.
                unsafe { device.free_memory(block.memory, None) };
            }
        }
        self.pools.clear();
        self.stats.vk_allocations = 0;
        self.stats.pool_blocks = 0;
        self.stats.pool_bytes = 0;
        self.stats.pool_used_bytes = 0;
        self.stats.dedicated_bytes = 0;
    }
}

#[inline]
fn align_up(value: u64, align: u64) -> Option<u64> {
    if align <= 1 {
        return Some(value);
    }
    let rem = value % align;
    if rem == 0 {
        Some(value)
    } else {
        value.checked_add(align - rem)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn free_list_allocates_aligns_and_coalesces() {
        let mut list = FreeList::new(1024);
        let a = list.allocate(100, 64).unwrap();
        let b = list.allocate(200, 256).unwrap();
        // [100..256) fits a 128-byte 64-aligned block at 128 via first-fit reuse of the alignment gap.
        let c = list.allocate(128, 64).unwrap();
        assert_eq!(a, 0);
        assert_eq!(b, 256);
        assert_eq!(c, 128);
        assert_eq!(list.used, 428);

        // Freeing b leaves a gap at [100..512), then freeing a and c coalesces back into [0..1024).
        list.free(b, 200);
        list.free(a, 100);
        list.free(c, 128);
        assert!(list.is_empty());
        assert_eq!(list.free, vec![(0, 1024)]);
    }

    #[test]
    fn free_list_reuses_gaps_and_handles_full_block() {
        let mut list = FreeList::new(512);
        let a = list.allocate(128, 128).unwrap();
        let b = list.allocate(128, 128).unwrap();
        let c = list.allocate(256, 128).unwrap();
        assert_eq!((a, b, c), (0, 128, 256));
        assert!(list.allocate(1, 1).is_none());

        list.free(b, 128);
        assert_eq!(list.allocate(64, 64), Some(128));
        assert_eq!(list.allocate(64, 64), Some(192));
        assert!(list.allocate(1, 1).is_none());
    }

    #[test]
    fn non_coherent_mapped_range_aligns_to_atom_and_clamps_to_block() {
        let alloc = Allocation {
            memory: vk::DeviceMemory::null(),
            offset: 100,
            size: 50,
            mapped: std::ptr::null_mut(),
            flags: vk::MemoryPropertyFlags::HOST_VISIBLE,
            pool: Some(PoolLocation {
                key: PoolKey { type_index: 0, linear: true, mapped: true },
                block_id: 1,
                block_size: 256,
            }),
        };
        let range = alloc.mapped_range(64);
        assert_eq!(range.offset, 64);
        assert_eq!(range.size, 128);

        let tail = Allocation { offset: 200, size: 56, ..alloc };
        let tail_range = tail.mapped_range(64);
        assert_eq!(tail_range.offset, 192);
        assert_eq!(tail_range.size, vk::WHOLE_SIZE);
    }
}

//! kernel objects and the per process handle table

use zakuro_common::hash::IntMap;
use zakuro_common::VAddr;

use super::sync::{AddressArbiter, Event, Mutex, Semaphore, Timer};
use super::thread::ThreadId;

/// a guest visible handle
pub type Handle = u32;

/// svcGetProcessId and friends take these instead of a real handle
pub const CURRENT_PROCESS: Handle = 0xFFFF_8001;
pub const CURRENT_THREAD: Handle = 0xFFFF_8000;

/// index into the kernel's object slab
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
pub struct ObjectId(pub u32);

#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub enum KObject {
    Thread(ThreadId),
    Event(Event),
    Mutex(Mutex),
    Semaphore(Semaphore),
    Timer(Timer),
    AddressArbiter(AddressArbiter),
    SharedMemory(SharedMemory),
    /// client end of an IPC session
    ClientSession(ClientSession),
    /// a named port a game can connect to, like srv:
    ClientPort(String),
    Process,
    ResourceLimit,
}

impl KObject {
    pub fn type_name(&self) -> &'static str {
        match self {
            KObject::Thread(_) => "Thread",
            KObject::Event(_) => "Event",
            KObject::Mutex(_) => "Mutex",
            KObject::Semaphore(_) => "Semaphore",
            KObject::Timer(_) => "Timer",
            KObject::AddressArbiter(_) => "AddressArbiter",
            KObject::SharedMemory(_) => "SharedMemory",
            KObject::ClientSession(_) => "ClientSession",
            KObject::ClientPort(_) => "ClientPort",
            KObject::Process => "Process",
            KObject::ResourceLimit => "ResourceLimit",
        }
    }
}

/// memory shared between processes, or a process and a service, GSP and HID both hand one to the game
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SharedMemory {
    pub name: String,
    /// addr in the owning process, or 0 when the kernel picks
    pub address: VAddr,
    pub size: u32,
    /// physical addr behind it, so it can be mapped elsewhere
    pub paddr: u32,
    pub mapped_at: Option<VAddr>,
    /// true when this object owns freshly allocated FCRAM pages that should be freed when its last handle closes
    #[serde(default)]
    pub owns_physical: bool,
}

/// the game's end of a connection to a service
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ClientSession {
    /// which HLE service handles this session's requests
    pub service: String,
    /// per session state, for services like FS handing out sub sessions
    pub subhandle: u32,
}

/// one slab entry
#[derive(Debug, serde::Serialize, serde::Deserialize)]
struct Slot {
    object: KObject,
    /// how many handles name this object
    refcount: u32,
}

#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct ObjectStore {
    slots: Vec<Option<Slot>>,
    free: Vec<u32>,
}

impl ObjectStore {
    pub fn insert(&mut self, object: KObject) -> ObjectId {
        let slot = Slot {
            object,
            refcount: 0,
        };
        if let Some(index) = self.free.pop() {
            self.slots[index as usize] = Some(slot);
            ObjectId(index)
        } else {
            self.slots.push(Some(slot));
            ObjectId(self.slots.len() as u32 - 1)
        }
    }

    pub fn get(&self, id: ObjectId) -> Option<&KObject> {
        self.slots
            .get(id.0 as usize)
            .and_then(|s| s.as_ref())
            .map(|s| &s.object)
    }

    pub fn get_mut(&mut self, id: ObjectId) -> Option<&mut KObject> {
        self.slots
            .get_mut(id.0 as usize)
            .and_then(|s| s.as_mut())
            .map(|s| &mut s.object)
    }

    /// counts one more holder, the kernel's own services use it to keep an object alive w/o any guest handle
    pub(crate) fn add_ref(&mut self, id: ObjectId) {
        if let Some(Some(slot)) = self.slots.get_mut(id.0 as usize) {
            slot.refcount += 1;
        }
    }

    /// counts one holder less, frees the object w/ the last and returns it
    pub(crate) fn release(&mut self, id: ObjectId) -> Option<KObject> {
        let Some(Some(slot)) = self.slots.get_mut(id.0 as usize) else {
            return None;
        };
        slot.refcount = slot.refcount.saturating_sub(1);
        if slot.refcount == 0 {
            let removed = self.slots[id.0 as usize].take().map(|slot| slot.object);
            self.free.push(id.0);
            removed
        } else {
            None
        }
    }

    /// how many hold the object, handles and the kernel's own holds alike
    pub(crate) fn refcount(&self, id: ObjectId) -> u32 {
        self.slots.get(id.0 as usize).and_then(|s| s.as_ref()).map_or(0, |s| s.refcount)
    }

    pub fn iter(&self) -> impl Iterator<Item = (ObjectId, &KObject)> {
        self.slots
            .iter()
            .enumerate()
            .filter_map(|(i, s)| s.as_ref().map(|s| (ObjectId(i as u32), &s.object)))
    }
}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub struct HandleTable {
    entries: IntMap<Handle, ObjectId>,
    next: Handle,
    /// names, only for logs, a handle leak is way easier to find when the log says what leaked
    labels: IntMap<Handle, String>,
}

impl Default for HandleTable {
    fn default() -> Self {
        HandleTable {
            entries: IntMap::default(),
            // real handles start way above zero so a zeroed variable used as a handle fails loudly
            next: 0x0001_0000,
            labels: IntMap::default(),
        }
    }
}

impl HandleTable {
    pub fn create(&mut self, store: &mut ObjectStore, id: ObjectId, label: &str) -> Handle {
        let handle = self.next;
        self.next += 1;
        self.entries.insert(handle, id);
        self.labels.insert(handle, label.to_owned());
        store.add_ref(id);
        handle
    }

    pub fn resolve(&self, handle: Handle) -> Option<ObjectId> {
        self.entries.get(&handle).copied()
    }

    /// a second handle naming an already known object
    pub fn duplicate_object(
        &mut self,
        store: &mut ObjectStore,
        id: ObjectId,
        label: &str,
    ) -> Handle {
        self.create(store, id, label)
    }

    pub fn close(&mut self, store: &mut ObjectStore, handle: Handle) -> bool {
        self.close_returning(store, handle).0
    }

    pub(crate) fn close_returning(&mut self, store: &mut ObjectStore, handle: Handle) -> (bool, Option<KObject>) {
        match self.entries.remove(&handle) {
            Some(id) => {
                self.labels.remove(&handle);
                (true, store.release(id))
            }
            None => (false, None),
        }
    }

    pub fn label(&self, handle: Handle) -> &str {
        self.labels.get(&handle).map_or("?", |s| s.as_str())
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = (Handle, ObjectId)> + '_ {
        self.entries.iter().map(|(&h, &id)| (h, id))
    }
}

/// Format 1 save-state deserialization mirror, before `SharedMemory::owns_physical` existed
pub(crate) mod v1 {
    use super::*;

    #[derive(serde::Deserialize)]
    #[cfg_attr(test, derive(serde::Serialize))]
    pub(crate) struct SharedMemoryV1 {
        pub name: String,
        pub address: VAddr,
        pub size: u32,
        pub paddr: u32,
        pub mapped_at: Option<VAddr>,
    }

    #[derive(serde::Deserialize)]
    #[cfg_attr(test, derive(serde::Serialize))]
    pub(crate) enum KObjectV1 {
        Thread(ThreadId),
        Event(Event),
        Mutex(Mutex),
        Semaphore(Semaphore),
        Timer(Timer),
        AddressArbiter(AddressArbiter),
        SharedMemory(SharedMemoryV1),
        ClientSession(ClientSession),
        ClientPort(String),
        Process,
        ResourceLimit,
    }

    #[derive(serde::Deserialize)]
    #[cfg_attr(test, derive(serde::Serialize))]
    struct SlotV1 {
        object: KObjectV1,
        refcount: u32,
    }

    #[derive(serde::Deserialize)]
    #[cfg_attr(test, derive(serde::Serialize))]
    pub(crate) struct ObjectStoreV1 {
        slots: Vec<Option<SlotV1>>,
        free: Vec<u32>,
    }

    #[cfg(test)]
    impl ObjectStoreV1 {
        pub(crate) fn with_shared_memory(shm: SharedMemoryV1) -> Self {
            ObjectStoreV1 {
                slots: vec![Some(SlotV1 {
                    object: KObjectV1::SharedMemory(shm),
                    refcount: 1,
                })],
                free: Vec::new(),
            }
        }
    }

    impl From<ObjectStoreV1> for ObjectStore {
        fn from(old: ObjectStoreV1) -> Self {
            ObjectStore {
                slots: old
                    .slots
                    .into_iter()
                    .map(|slot| {
                        slot.map(|slot| Slot {
                            object: match slot.object {
                                KObjectV1::Thread(id) => KObject::Thread(id),
                                KObjectV1::Event(e) => KObject::Event(e),
                                KObjectV1::Mutex(m) => KObject::Mutex(m),
                                KObjectV1::Semaphore(s) => KObject::Semaphore(s),
                                KObjectV1::Timer(t) => KObject::Timer(t),
                                KObjectV1::AddressArbiter(a) => KObject::AddressArbiter(a),
                                KObjectV1::SharedMemory(shm) => KObject::SharedMemory(SharedMemory {
                                    name: shm.name,
                                    address: shm.address,
                                    size: shm.size,
                                    paddr: shm.paddr,
                                    mapped_at: shm.mapped_at,
                                    owns_physical: false,
                                }),
                                KObjectV1::ClientSession(c) => KObject::ClientSession(c),
                                KObjectV1::ClientPort(p) => KObject::ClientPort(p),
                                KObjectV1::Process => KObject::Process,
                                KObjectV1::ResourceLimit => KObject::ResourceLimit,
                            },
                            refcount: slot.refcount,
                        })
                    })
                    .collect(),
                free: old.free,
            }
        }
    }
}

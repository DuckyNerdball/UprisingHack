//! Tier 1 automated two-client TCP room + UDS integration tests for Together feasibility.
//!
//! Spins up a real loopback `room::Server`, joins two `room::Connection`s over TCP,
//! attaches them to two `System`s with distinct `console_id`s, and verifies:
//! - `SessionState` transitions across `Offline` -> `InRoom` -> `Hosting`/`Connecting`/`Client` -> `Offline`
//! - `InitializeWithVersion`, `CreateNetwork2`, `SetApplicationData`, `GetApplicationData`,
//!   `StartScan`, `ConnectNetwork2`, `GetConnectionStatus`, `GetNodeInformation`
//! - Bidirectional `Bind`, `SendTo`, and `PullPacket` unicast and broadcast payload integrity
//! - Abrupt TCP peer drop visibility on both host and client, including `status_event` signaling
//! - Server teardown transitioning remaining peers back to `WirelessRole::Offline`

use std::time::{Duration, Instant};

use zakuro_core::kernel::ipc::{CommandBuffer, Descriptor};
use zakuro_core::kernel::object::{Handle, KObject};
use zakuro_core::memory::{MemoryRegion, MemoryState, Permission};
use zakuro_core::room::{Connection, Server};
use zakuro_core::services::uds;
use zakuro_core::services::{handle_request, Target};
use zakuro_core::{Config, SessionState, System, WirelessRole};

const NOT_CONNECTED: u32 = 3;
const HOST: u32 = 6;
const CLIENT: u32 = 9;
const LOST: u32 = 4;
const BROADCAST_NODE: u16 = 0xFFFF;
const NETWORK_SIZE: usize = 0x108;

/// Creates a `System` with a single thread, distinct `console_id`, mapped app buffers at
/// `0x0800_0000`, and a TLS static buffer at `0x0800_3000`.
fn make_console(console_id: u64, username: &str) -> (System, CommandBuffer) {
    let config = Config {
        console_id,
        username: username.to_owned(),
        ..Config::default()
    };
    let mut system = System::new(config);
    let id = system
        .kernel
        .create_thread("main", 0x0010_0000, 0x1000_0000, 0, 0x30, 0);
    system.map_tls_page(id);
    system.kernel.current_thread = Some(id);
    let tls = system.kernel.thread(id).tls;

    let page = system
        .memory
        .phys
        .allocate(MemoryRegion::Application, 0x4000)
        .expect("allocate test IPC buffer");
    system.memory.map(
        0x0800_0000,
        page.addr,
        0x4000,
        Permission::RW,
        MemoryState::Private,
    );
    system
        .memory
        .write_bytes(tls + 0x180, &Descriptor::static_buffer(0x1000, 0).to_le_bytes());
    system
        .memory
        .write_bytes(tls + 0x184, &0x0800_3000u32.to_le_bytes());

    (system, CommandBuffer::new(tls))
}

fn uds_request(system: &mut System, buffer: &CommandBuffer, words: &[u32]) -> u32 {
    for (i, word) in words.iter().enumerate() {
        buffer.set(&mut system.memory, i as u32, *word);
    }
    handle_request(system, Target::service("nwm::UDS".into(), 0));
    buffer.get(&mut system.memory, 1)
}

fn uds_initialize(system: &mut System, buffer: &CommandBuffer, console_id: u64, name: &str) -> Handle {
    let mut words = vec![0x001B_0302, 0x1000];
    let mut node = [0u8; 40];
    node[0..8].copy_from_slice(&console_id.to_le_bytes());
    for (i, unit) in name.encode_utf16().take(10).enumerate() {
        node[8 + i * 2..10 + i * 2].copy_from_slice(&unit.to_le_bytes());
    }
    words.extend(
        node.chunks(4)
            .map(|chunk| u32::from_le_bytes(chunk.try_into().unwrap())),
    );
    words.extend([0x400, 0, 0]);
    assert_eq!(uds_request(system, buffer, &words), 0);
    buffer.get(&mut system.memory, 3)
}

fn event_signaled(system: &System, handle: Handle) -> bool {
    let id = system
        .kernel
        .handles
        .resolve(handle)
        .expect("valid status event handle");
    match system.kernel.objects.get(id) {
        Some(KObject::Event(event)) => event.signaled,
        other => panic!("expected Event object, got {other:?}"),
    }
}

fn clear_event(system: &mut System, handle: Handle) {
    let id = system
        .kernel
        .handles
        .resolve(handle)
        .expect("valid status event handle");
    match system.kernel.objects.get_mut(id) {
        Some(KObject::Event(event)) => event.signaled = false,
        other => panic!("expected Event object, got {other:?}"),
    }
}

fn wait_until(timeout: Duration, mut step: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if step() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    step()
}

fn get_connection_status(system: &mut System, buffer: &CommandBuffer) -> [u32; 12] {
    assert_eq!(uds_request(system, buffer, &[0x000B_0000]), 0);
    std::array::from_fn(|i| buffer.get(&mut system.memory, 2 + i as u32))
}

fn get_node_information(system: &mut System, buffer: &CommandBuffer, node_id: u16) -> [u8; 40] {
    assert_eq!(uds_request(system, buffer, &[0x000D_0040, node_id as u32]), 0);
    let mut out = [0u8; 40];
    for i in 0..10 {
        let word = buffer.get(&mut system.memory, 2 + i as u32);
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_le_bytes());
    }
    out
}

fn pull_packet(system: &mut System, buffer: &CommandBuffer, bind_id: u32) -> (Vec<u8>, u32) {
    assert_eq!(
        uds_request(system, buffer, &[0x0014_00C0, bind_id, 0x172, 0x5C8]),
        0
    );
    let size = buffer.get(&mut system.memory, 2) as usize;
    let from = buffer.get(&mut system.memory, 3);
    let mut data = vec![0u8; size];
    system.memory.read_bytes(0x0800_3000, &mut data);
    (data, from)
}

fn send_to(system: &mut System, buffer: &CommandBuffer, to: u16, channel: u8, payload: &[u8]) {
    system.memory.write_bytes(0x0800_0800, payload);
    let words = ((payload.len() + 3) / 4) as u32;
    assert_eq!(
        uds_request(
            system,
            buffer,
            &[
                0x0017_0182,
                0,
                to as u32,
                channel as u32,
                words,
                payload.len() as u32,
                0,
                Descriptor::static_buffer(payload.len() as u32, 0),
                0x0800_0800,
            ],
        ),
        0
    );
}

#[test]
fn two_clients_tcp_room_end_to_end_and_abrupt_client_drop() {
    let server = Server::start(0, "together-test", "", 6).expect("start loopback room server");
    let address = format!("127.0.0.1:{}", server.port());

    let host_conn = Connection::join(&address, "Host", "").expect("host joins room");
    let client_conn = Connection::join(&address, "Client", "").expect("client joins room");
    assert_ne!(host_conn.mac(), client_conn.mac());

    let host_id = 0x5A4B_0000_0000_0001u64;
    let client_id = 0x5A4B_0000_0000_0002u64;
    let (mut host, host_buf) = make_console(host_id, "Host");
    let (mut client, client_buf) = make_console(client_id, "Client");

    // 1. Offline before room link is attached
    assert_eq!(host.session_state(), SessionState::default());
    assert!(!host.session_state().is_multiplayer());
    assert!(!host.session_state().in_uds_network());
    assert_eq!(client.session_state(), SessionState::default());

    // 2. Attach TCP room links -> InRoom
    host.room = Some(host_conn.link());
    client.room = Some(client_conn.link());
    assert_eq!(
        host.session_state(),
        SessionState {
            role: WirelessRole::InRoom,
            peer_count: 0,
            max_peers: 0,
        }
    );
    assert!(host.session_state().is_multiplayer());
    assert!(!host.session_state().in_uds_network());
    assert_eq!(client.session_state().role, WirelessRole::InRoom);

    // Wait for initial room member list to arrive over TCP
    assert!(wait_until(Duration::from_secs(2), || {
        host.room.as_ref().and_then(|r| r.member_macs()).is_some_and(|m| m.len() == 2)
            && client.room.as_ref().and_then(|r| r.member_macs()).is_some_and(|m| m.len() == 2)
    }));

    // 3. InitializeWithVersion on both consoles
    let host_status_handle = uds_initialize(&mut host, &host_buf, host_id, "Host");
    let _client_status_handle = uds_initialize(&mut client, &client_buf, client_id, "Client");
    assert_eq!(host.session_state().role, WirelessRole::InRoom);
    assert_eq!(client.session_state().role, WirelessRole::InRoom);

    // 4. Host creates a 6-player network (CreateNetwork2) and sets application data
    let mut network = vec![0u8; NETWORK_SIZE];
    network[0x10..0x14].copy_from_slice(&0x0003_0100u32.to_be_bytes());
    network[0x14] = 1;
    network[0x18..0x1C].copy_from_slice(&0x544F_4745u32.to_be_bytes());
    network[0x1D] = 6;
    host.memory.write_bytes(0x0800_0000, &network);
    let passphrase = b"kiu-pass";
    host.memory.write_bytes(0x0800_0200, passphrase);
    assert_eq!(
        uds_request(
            &mut host,
            &host_buf,
            &[
                0x001D_0044,
                passphrase.len() as u32,
                Descriptor::static_buffer(NETWORK_SIZE as u32, 1),
                0x0800_0000,
                Descriptor::static_buffer(passphrase.len() as u32, 0),
                0x0800_0200,
            ],
        ),
        0
    );
    assert_eq!(
        host.session_state(),
        SessionState {
            role: WirelessRole::Hosting,
            peer_count: 1,
            max_peers: 6,
        }
    );
    assert!(host.session_state().in_uds_network());

    let app_data = b"KIU-TOGETHER-LOBBY-v1";
    host.memory.write_bytes(0x0800_0400, app_data);
    assert_eq!(
        uds_request(
            &mut host,
            &host_buf,
            &[
                0x0010_0042,
                app_data.len() as u32,
                Descriptor::static_buffer(app_data.len() as u32, 0),
                0x0800_0400,
            ],
        ),
        0
    );

    // 5. Beacon goes out and Client discovers it via StartScan
    let mut scan_words = vec![0x000F_0404, 0x1000];
    scan_words.extend([0u32; 13]);
    scan_words[4] = 0xFFFF_FFFF;
    scan_words[5] = 0xFFFF;
    scan_words.extend([0x0003_0100, 1, 0, 0, (0x1000 << 4) | 12, 0x0800_1000]);

    let mut found_beacon = false;
    assert!(wait_until(Duration::from_secs(2), || {
        uds::tick(&mut host);
        uds::tick(&mut client);
        assert_eq!(uds_request(&mut client, &client_buf, &scan_words), 0);
        let mut hdr = [0u8; 12];
        client.memory.read_bytes(0x0800_1000, &mut hdr);
        let count = u32::from_le_bytes(hdr[8..12].try_into().unwrap());
        if count == 1 {
            found_beacon = true;
            true
        } else {
            false
        }
    }));
    assert!(found_beacon, "client StartScan must discover host beacon");

    // 6. Client joins via ConnectNetwork2
    let mut target_network = network.clone();
    target_network[0..6].copy_from_slice(&host_conn.mac());
    client.memory.write_bytes(0x0800_0000, &target_network);
    client.memory.write_bytes(0x0800_0200, passphrase);
    uds_request(
        &mut client,
        &client_buf,
        &[
            0x001E_0084,
            1,
            passphrase.len() as u32,
            Descriptor::static_buffer(NETWORK_SIZE as u32, 1),
            0x0800_0000,
            Descriptor::static_buffer(passphrase.len() as u32, 0),
            0x0800_0200,
        ],
    );
    assert_eq!(client.session_state().role, WirelessRole::Connecting);
    assert!(client.session_state().in_uds_network());

    assert!(wait_until(Duration::from_secs(2), || {
        uds::tick(&mut host);
        uds::tick(&mut client);
        client.session_state().role == WirelessRole::Client && host.session_state().peer_count == 2
    }));

    assert_eq!(
        host.session_state(),
        SessionState {
            role: WirelessRole::Hosting,
            peer_count: 2,
            max_peers: 6,
        }
    );
    assert_eq!(
        client.session_state(),
        SessionState {
            role: WirelessRole::Client,
            peer_count: 2,
            max_peers: 6,
        }
    );
    assert_eq!(client_buf.get(&mut client.memory, 1), 0, "ConnectNetwork2 succeeded");

    // 7. Verify GetConnectionStatus, GetNodeInformation, and GetApplicationData
    let host_status = get_connection_status(&mut host, &host_buf);
    assert_eq!(host_status[0], HOST);
    assert_eq!(host_status[2] & 0xFFFF, 1, "host node_id == 1");
    assert_eq!(host_status[11] & 0xFF, 2, "host total == 2");
    assert_eq!((host_status[11] >> 8) & 0xFF, 6, "host max == 6");
    assert_eq!(host_status[11] >> 16, 0b11, "host bitmask == 0b11");

    let client_status = get_connection_status(&mut client, &client_buf);
    assert_eq!(client_status[0], CLIENT);
    assert_eq!(client_status[2] & 0xFFFF, 2, "client node_id == 2");
    assert_eq!(client_status[11] & 0xFF, 2, "client total == 2");
    assert_eq!((client_status[11] >> 8) & 0xFF, 6, "client max == 6");
    assert_eq!(client_status[11] >> 16, 0b11, "client bitmask == 0b11");

    let node1 = get_node_information(&mut client, &client_buf, 1);
    assert_eq!(u64::from_le_bytes(node1[0..8].try_into().unwrap()), host_id);
    assert_eq!(u16::from_le_bytes([node1[0x20], node1[0x21]]), 1);

    let node2 = get_node_information(&mut host, &host_buf, 2);
    assert_eq!(u64::from_le_bytes(node2[0..8].try_into().unwrap()), client_id);
    assert_eq!(u16::from_le_bytes([node2[0x20], node2[0x21]]), 2);

    assert_eq!(
        uds_request(&mut client, &client_buf, &[0x0011_0040, 0xC8]),
        0
    );
    let got_app_len = client_buf.get(&mut client.memory, 2) as usize;
    assert_eq!(got_app_len, app_data.len());
    let mut got_app = vec![0u8; got_app_len];
    client.memory.read_bytes(0x0800_3000, &mut got_app);
    assert_eq!(got_app, app_data);

    // 8. Bidirectional Bind / SendTo / PullPacket (unicast + broadcast)
    assert_eq!(
        uds_request(&mut host, &host_buf, &[0x0012_0100, 1, 0x5F4, 1, BROADCAST_NODE as u32]),
        0
    );
    assert_eq!(
        uds_request(&mut client, &client_buf, &[0x0012_0100, 1, 0x5F4, 1, BROADCAST_NODE as u32]),
        0
    );

    send_to(&mut client, &client_buf, 1, 1, b"client-unicast");
    send_to(&mut client, &client_buf, BROADCAST_NODE, 1, b"client-broadcast");
    send_to(&mut host, &host_buf, 2, 1, b"host-unicast");
    send_to(&mut host, &host_buf, BROADCAST_NODE, 1, b"host-broadcast");

    let mut host_received = Vec::new();
    let mut client_received = Vec::new();
    assert!(wait_until(Duration::from_secs(2), || {
        uds::tick(&mut host);
        uds::tick(&mut client);
        let (data, from) = pull_packet(&mut host, &host_buf, 1);
        if !data.is_empty() {
            host_received.push((from, data));
        }
        let (data, from) = pull_packet(&mut client, &client_buf, 1);
        if !data.is_empty() {
            client_received.push((from, data));
        }
        host_received.len() == 2 && client_received.len() == 2
    }));

    assert_eq!(
        host_received,
        vec![
            (2, b"client-unicast".to_vec()),
            (2, b"client-broadcast".to_vec()),
        ]
    );
    assert_eq!(
        client_received,
        vec![
            (1, b"host-unicast".to_vec()),
            (1, b"host-broadcast".to_vec()),
        ]
    );

    // 9. Abrupt client TCP drop (no DisconnectNetwork) -> Host drops peer and signals status_event
    clear_event(&mut host, host_status_handle);
    assert!(!event_signaled(&host, host_status_handle));
    drop(client_conn);

    assert!(wait_until(Duration::from_secs(2), || {
        uds::tick(&mut host);
        host.session_state().peer_count == 1
    }));
    assert_eq!(
        host.session_state(),
        SessionState {
            role: WirelessRole::Hosting,
            peer_count: 1,
            max_peers: 6,
        }
    );
    assert!(
        event_signaled(&host, host_status_handle),
        "abrupt TCP drop must signal host status_event"
    );
    let after_drop = get_connection_status(&mut host, &host_buf);
    assert_eq!(after_drop[0], HOST);
    assert_eq!(after_drop[11] & 0xFF, 1, "host total == 1 after client drop");
    assert_eq!(after_drop[11] >> 16, 0b01, "only host node remains");
    assert_eq!(after_drop[2] >> 16, 0b10, "changed bitmask reports node 2 departed");

    // 10. Server teardown -> remaining peer transitions back to Offline
    drop(server);
    assert!(wait_until(Duration::from_secs(2), || {
        uds::tick(&mut host);
        host.session_state().role == WirelessRole::Offline
    }));
    assert_eq!(host.session_state(), SessionState::default());
    assert!(!host.session_state().is_multiplayer());
    assert!(!host.session_state().in_uds_network());
    drop(host_conn);
}

#[test]
fn abrupt_host_tcp_drop_ends_client_session_cleanly() {
    let server = Server::start(0, "together-host-drop", "", 6).expect("start loopback room server");
    let address = format!("127.0.0.1:{}", server.port());

    let host_conn = Connection::join(&address, "Host", "").expect("host joins room");
    let client_conn = Connection::join(&address, "Client", "").expect("client joins room");

    let (mut host, host_buf) = make_console(0x5A4B_0000_0000_0011, "Host");
    let (mut client, client_buf) = make_console(0x5A4B_0000_0000_0012, "Client");
    host.room = Some(host_conn.link());
    client.room = Some(client_conn.link());

    assert!(wait_until(Duration::from_secs(2), || {
        host.room.as_ref().and_then(|r| r.member_macs()).is_some_and(|m| m.len() == 2)
            && client.room.as_ref().and_then(|r| r.member_macs()).is_some_and(|m| m.len() == 2)
    }));

    let _host_status = uds_initialize(&mut host, &host_buf, 0x5A4B_0000_0000_0011, "Host");
    let client_status_handle = uds_initialize(&mut client, &client_buf, 0x5A4B_0000_0000_0012, "Client");

    let mut network = vec![0u8; NETWORK_SIZE];
    network[0x10..0x14].copy_from_slice(&0x0003_0100u32.to_be_bytes());
    network[0x18..0x1C].copy_from_slice(&0x1234_5678u32.to_be_bytes());
    network[0x1D] = 4;
    host.memory.write_bytes(0x0800_0000, &network);
    host.memory.write_bytes(0x0800_0200, b"pass");
    assert_eq!(
        uds_request(
            &mut host,
            &host_buf,
            &[
                0x001D_0044,
                4,
                Descriptor::static_buffer(NETWORK_SIZE as u32, 1),
                0x0800_0000,
                Descriptor::static_buffer(4, 0),
                0x0800_0200,
            ],
        ),
        0
    );

    network[0..6].copy_from_slice(&host_conn.mac());
    client.memory.write_bytes(0x0800_0000, &network);
    client.memory.write_bytes(0x0800_0200, b"pass");
    uds_request(
        &mut client,
        &client_buf,
        &[
            0x001E_0084,
            1,
            4,
            Descriptor::static_buffer(NETWORK_SIZE as u32, 1),
            0x0800_0000,
            Descriptor::static_buffer(4, 0),
            0x0800_0200,
        ],
    );
    assert!(wait_until(Duration::from_secs(2), || {
        uds::tick(&mut host);
        uds::tick(&mut client);
        client.session_state().role == WirelessRole::Client
    }));

    // Abrupt host TCP drop (no DestroyNetwork) -> Client ends session with LOST and signals status_event
    clear_event(&mut client, client_status_handle);
    drop(host_conn);

    assert!(wait_until(Duration::from_secs(2), || {
        uds::tick(&mut client);
        client.session_state().role == WirelessRole::InRoom
    }));
    assert_eq!(
        client.session_state(),
        SessionState {
            role: WirelessRole::InRoom,
            peer_count: 0,
            max_peers: 0,
        }
    );
    assert!(
        event_signaled(&client, client_status_handle),
        "abrupt host TCP drop must signal client status_event"
    );
    let status = get_connection_status(&mut client, &client_buf);
    assert_eq!(status[0], NOT_CONNECTED);
    assert_eq!(status[1], LOST);

    // Server teardown transitions Client back to Offline
    drop(server);
    assert!(wait_until(Duration::from_secs(2), || {
        uds::tick(&mut client);
        client.session_state().role == WirelessRole::Offline
    }));
    assert_eq!(client.session_state(), SessionState::default());
    drop(client_conn);
}

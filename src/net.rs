// Tabelas de conexoes do Windows (iphlpapi): sockets UDP e conexoes TCP por processo,
// e o fechamento forcado de conexoes TCP IPv4 (precisa de administrador).
use std::collections::HashSet;
use std::ffi::c_void;

const AF_INET: u32 = 2;
const AF_INET6: u32 = 23;
const UDP_TABLE_OWNER_PID: u32 = 1;
const TCP_TABLE_OWNER_PID_CONNECTIONS: u32 = 4;
const MIB_TCP_STATE_ESTAB: u32 = 5;
const MIB_TCP_STATE_DELETE_TCB: u32 = 12;
const ERROR_INSUFFICIENT_BUFFER: u32 = 122;

#[link(name = "iphlpapi")]
extern "system" {
    fn GetExtendedUdpTable(table: *mut c_void, size: *mut u32, order: i32, af: u32, class: u32, reserved: u32) -> u32;
    fn GetExtendedTcpTable(table: *mut c_void, size: *mut u32, order: i32, af: u32, class: u32, reserved: u32) -> u32;
    fn SetTcpEntry(row: *const MibTcpRow) -> u32;
}

#[repr(C)]
#[derive(Clone, Copy)]
struct MibUdpRowOwnerPid {
    local_addr: u32,
    local_port: u32,
    owning_pid: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct MibUdp6RowOwnerPid {
    local_addr: [u8; 16],
    local_scope_id: u32,
    local_port: u32,
    owning_pid: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct MibTcpRowOwnerPid {
    state: u32,
    local_addr: u32,
    local_port: u32,
    remote_addr: u32,
    remote_port: u32,
    owning_pid: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct MibTcp6RowOwnerPid {
    local_addr: [u8; 16],
    local_scope_id: u32,
    local_port: u32,
    remote_addr: [u8; 16],
    remote_scope_id: u32,
    remote_port: u32,
    state: u32,
    owning_pid: u32,
}

#[repr(C)]
struct MibTcpRow {
    state: u32,
    local_addr: u32,
    local_port: u32,
    remote_addr: u32,
    remote_port: u32,
}

/// Le uma tabela: buffer com u32 (numero de linhas) seguido das linhas.
fn read_table<T: Copy>(f: unsafe extern "system" fn(*mut c_void, *mut u32, i32, u32, u32, u32) -> u32, af: u32, class: u32) -> Vec<T> {
    let mut size: u32 = 0;
    unsafe {
        let r = f(std::ptr::null_mut(), &mut size, 0, af, class, 0);
        if r != ERROR_INSUFFICIENT_BUFFER && r != 0 {
            return Vec::new();
        }
        for _ in 0..4 {
            // Folga para linhas que surgem entre as duas chamadas. Buffer em u64 para alinhar.
            size += 4096;
            let mut buf = vec![0u64; (size as usize + 7) / 8];
            let r = f(buf.as_mut_ptr() as *mut c_void, &mut size, 0, af, class, 0);
            if r == ERROR_INSUFFICIENT_BUFFER {
                continue;
            }
            if r != 0 {
                return Vec::new();
            }
            let base = buf.as_ptr() as *const u8;
            let count = *(base as *const u32) as usize;
            // As linhas comecam no primeiro offset alinhado depois do contador (4 bytes; todas as linhas sao de u32).
            let rows = base.add(4) as *const T;
            return (0..count).map(|i| std::ptr::read_unaligned(rows.add(i))).collect();
        }
    }
    Vec::new()
}

fn port(raw: u32) -> u16 {
    u16::from_be((raw & 0xffff) as u16)
}

/// Sockets UDP (v4 e v6) dos processos dados, como "v4:porta"/"v6:porta".
pub fn udp_sockets(pids: &HashSet<u32>) -> HashSet<String> {
    let mut out = HashSet::new();
    for row in read_table::<MibUdpRowOwnerPid>(GetExtendedUdpTable, AF_INET, UDP_TABLE_OWNER_PID) {
        if pids.contains(&row.owning_pid) {
            out.insert(format!("{}:v4:{}", row.owning_pid, port(row.local_port)));
        }
    }
    for row in read_table::<MibUdp6RowOwnerPid>(GetExtendedUdpTable, AF_INET6, UDP_TABLE_OWNER_PID) {
        if pids.contains(&row.owning_pid) {
            out.insert(format!("{}:v6:{}", row.owning_pid, port(row.local_port)));
        }
    }
    out
}

pub struct TcpSummary {
    pub v4_established: usize,
    pub v6_established: usize,
}

pub fn tcp_summary(pids: &HashSet<u32>) -> TcpSummary {
    let v4 = read_table::<MibTcpRowOwnerPid>(GetExtendedTcpTable, AF_INET, TCP_TABLE_OWNER_PID_CONNECTIONS)
        .into_iter()
        .filter(|r| pids.contains(&r.owning_pid) && r.state == MIB_TCP_STATE_ESTAB)
        .count();
    let v6 = read_table::<MibTcp6RowOwnerPid>(GetExtendedTcpTable, AF_INET6, TCP_TABLE_OWNER_PID_CONNECTIONS)
        .into_iter()
        .filter(|r| pids.contains(&r.owning_pid) && r.state == MIB_TCP_STATE_ESTAB)
        .count();
    TcpSummary { v4_established: v4, v6_established: v6 }
}

/// Fecha as conexoes TCP IPv4 estabelecidas dos processos dados (o Discord reconecta sozinho).
/// Devolve quantas foram fechadas.
pub fn kill_tcp_v4(pids: &HashSet<u32>) -> usize {
    let mut killed = 0;
    for r in read_table::<MibTcpRowOwnerPid>(GetExtendedTcpTable, AF_INET, TCP_TABLE_OWNER_PID_CONNECTIONS) {
        if !pids.contains(&r.owning_pid) || r.state != MIB_TCP_STATE_ESTAB {
            continue;
        }
        let row = MibTcpRow {
            state: MIB_TCP_STATE_DELETE_TCB,
            local_addr: r.local_addr,
            local_port: r.local_port,
            remote_addr: r.remote_addr,
            remote_port: r.remote_port,
        };
        if unsafe { SetTcpEntry(&row) } == 0 {
            killed += 1;
        }
    }
    killed
}

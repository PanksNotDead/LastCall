//! Защита от утечек: пока VPN включён, фильтры Windows (WFP) пропускают наружу только
//! туннель, саму программу LastCall (её связь с VK), петлю 127.0.0.1 и служебное (DHCP, соседи IPv6).
//! Остальное — и IPv4, и IPv6 — блокируется. Сеанс фильтров «динамический»: если программа
//! упадёт, Windows сама их снимет и интернет не останется закрытым.
use std::ptr::{null, null_mut};
use windows_sys::core::GUID;
use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::NetworkManagement::WindowsFilteringPlatform::*;

pub struct Fence { engine: HANDLE, dns: Vec<u64> }
unsafe impl Send for Fence {}

const SUBLAYER: GUID = GUID::from_u128(0x6c3b_8e2a_4f51_4b7e_9a1d_1c2b_3d4e_5f60);

fn wide(s: &str) -> Vec<u16> { s.encode_utf16().chain([0]).collect() }

struct Cond { key: GUID, m: FWP_MATCH_TYPE, v: FWP_CONDITION_VALUE0 }

impl Fence {
    /// Ставит фильтры. `tunnel` — LUID адаптера LastCall.
    pub fn up(tunnel: u64) -> Result<Fence, String> {
        unsafe {
            let mut name = wide("LastCall");
            let mut s: FWPM_SESSION0 = std::mem::zeroed();
            s.flags = FWPM_SESSION_FLAG_DYNAMIC;
            s.displayData.name = name.as_mut_ptr();
            let mut engine: HANDLE = null_mut();
            let r = FwpmEngineOpen0(null(), 10 /* RPC_C_AUTHN_WINNT */, null(), &s, &mut engine);
            if r != 0 { return Err(format!("фильтры Windows недоступны (ошибка {r})")); }
            let mut f = Fence { engine, dns: vec![] };
            f.build(tunnel)?;
            Ok(f)
        }
    }

    unsafe fn build(&mut self, tunnel: u64) -> Result<(), String> {
        if FwpmTransactionBegin0(self.engine, 0) != 0 { return Err("фильтры: транзакция не началась".into()); }
        let r = self.rules(tunnel);
        if r.is_err() { FwpmTransactionAbort0(self.engine); return r; }
        if FwpmTransactionCommit0(self.engine) != 0 { return Err("фильтры: не применились".into()); }
        Ok(())
    }

    unsafe fn rules(&mut self, tunnel: u64) -> Result<(), String> {
        let mut name = wide("LastCall");
        let mut sl: FWPM_SUBLAYER0 = std::mem::zeroed();
        sl.subLayerKey = SUBLAYER;
        sl.displayData.name = name.as_mut_ptr();
        sl.weight = 0xFFFF;
        let r = FwpmSubLayerAdd0(self.engine, &sl, null_mut());
        if r != 0 && r != 0x8032_0009 /* уже есть */ { return Err(format!("фильтры: подслой ({r:#x})")); }

        // Своя программа: ей можно в обычную сеть — это связь с VK.
        let exe = wide(&std::env::current_exe().map_err(|e| e.to_string())?.to_string_lossy());
        let mut app: *mut FWP_BYTE_BLOB = null_mut();
        if FwpmGetAppIdFromFileName0(exe.as_ptr(), &mut app) != 0 { return Err("фильтры: не узнать путь программы".into()); }
        let mut luid = tunnel;
        let v4 = [FWPM_LAYER_ALE_AUTH_CONNECT_V4, FWPM_LAYER_ALE_AUTH_RECV_ACCEPT_V4];
        let v6 = [FWPM_LAYER_ALE_AUTH_CONNECT_V6, FWPM_LAYER_ALE_AUTH_RECV_ACCEPT_V6];
        let res = (|| -> Result<(), String> {
            for layer in v4.iter().chain(v6.iter()) {
                self.add(*layer, FWP_ACTION_PERMIT, 15, &[Cond { key: FWPM_CONDITION_ALE_APP_ID, m: FWP_MATCH_EQUAL, v: FWP_CONDITION_VALUE0 { r#type: FWP_BYTE_BLOB_TYPE, Anonymous: FWP_CONDITION_VALUE0_0 { byteBlob: app } } }])?;
                self.add(*layer, FWP_ACTION_PERMIT, 14, &[Cond { key: FWPM_CONDITION_IP_LOCAL_INTERFACE, m: FWP_MATCH_EQUAL, v: FWP_CONDITION_VALUE0 { r#type: FWP_UINT64, Anonymous: FWP_CONDITION_VALUE0_0 { uint64: &mut luid } } }])?;
                self.add(*layer, FWP_ACTION_PERMIT, 13, &[Cond { key: FWPM_CONDITION_FLAGS, m: FWP_MATCH_FLAGS_ALL_SET, v: FWP_CONDITION_VALUE0 { r#type: FWP_UINT32, Anonymous: FWP_CONDITION_VALUE0_0 { uint32: FWP_CONDITION_FLAG_IS_LOOPBACK } } }])?;
            }
            // DHCP: без него компьютер через время потеряет адрес в обычной сети.
            for layer in v4 { self.add(layer, FWP_ACTION_PERMIT, 12, &[udp(), port(FWPM_CONDITION_IP_REMOTE_PORT, 67), port(FWPM_CONDITION_IP_LOCAL_PORT, 68)])?; }
            for layer in v6 { self.add(layer, FWP_ACTION_PERMIT, 12, &[udp(), port(FWPM_CONDITION_IP_REMOTE_PORT, 547), port(FWPM_CONDITION_IP_LOCAL_PORT, 546)])?; }
            // Обнаружение соседей IPv6 (ICMPv6): без него не работает сама сеть.
            for layer in v6 { self.add(layer, FWP_ACTION_PERMIT, 12, &[Cond { key: FWPM_CONDITION_IP_PROTOCOL, m: FWP_MATCH_EQUAL, v: FWP_CONDITION_VALUE0 { r#type: FWP_UINT8, Anonymous: FWP_CONDITION_VALUE0_0 { uint8: 58 } } }])?; }
            // Всё остальное — запрещено.
            for layer in v4.iter().chain(v6.iter()) { self.add(*layer, FWP_ACTION_BLOCK, 0, &[])?; }
            Ok(())
        })();
        FwpmFreeMemory0(&mut app as *mut _ as *mut *mut core::ffi::c_void);
        res
    }

    unsafe fn add(&mut self, layer: GUID, action: FWP_ACTION_TYPE, weight: u8, conds: &[Cond]) -> Result<u64, String> {
        let mut name = wide("LastCall");
        let mut c: Vec<FWPM_FILTER_CONDITION0> = conds.iter().map(|c| FWPM_FILTER_CONDITION0 { fieldKey: c.key, matchType: c.m, conditionValue: c.v }).collect();
        let mut f: FWPM_FILTER0 = std::mem::zeroed();
        f.displayData.name = name.as_mut_ptr();
        f.layerKey = layer;
        f.subLayerKey = SUBLAYER;
        f.weight = FWP_VALUE0 { r#type: FWP_UINT8, Anonymous: FWP_VALUE0_0 { uint8: weight } };
        f.numFilterConditions = c.len() as u32;
        f.filterCondition = if c.is_empty() { null_mut() } else { c.as_mut_ptr() };
        f.action.r#type = action;
        let mut id = 0u64;
        let r = FwpmFilterAdd0(self.engine, &f, null_mut(), &mut id);
        if r != 0 { return Err(format!("фильтры: правило не добавлено ({r:#x})")); }
        Ok(id)
    }

    /// Пока связь восстанавливается, программе нужно узнать адреса VK по именам, а это делает
    /// служба DNS Windows, а не сама программа. На это время пропускаем только запросы имён (порт 53).
    pub fn allow_dns(&mut self, on: bool) {
        unsafe {
            if on && self.dns.is_empty() {
                for layer in [FWPM_LAYER_ALE_AUTH_CONNECT_V4, FWPM_LAYER_ALE_AUTH_CONNECT_V6] {
                    for proto in [17u8, 6] {
                        if let Ok(id) = self.add(layer, FWP_ACTION_PERMIT, 11, &[Cond { key: FWPM_CONDITION_IP_PROTOCOL, m: FWP_MATCH_EQUAL, v: FWP_CONDITION_VALUE0 { r#type: FWP_UINT8, Anonymous: FWP_CONDITION_VALUE0_0 { uint8: proto } } }, port(FWPM_CONDITION_IP_REMOTE_PORT, 53)]) { self.dns.push(id); }
                    }
                }
            } else if !on {
                for id in self.dns.drain(..) { FwpmFilterDeleteById0(self.engine, id); }
            }
        }
    }
}
impl Drop for Fence {
    // Закрытие динамического сеанса снимает все его фильтры.
    fn drop(&mut self) { unsafe { FwpmEngineClose0(self.engine); } }
}

fn udp() -> Cond { Cond { key: FWPM_CONDITION_IP_PROTOCOL, m: FWP_MATCH_EQUAL, v: FWP_CONDITION_VALUE0 { r#type: FWP_UINT8, Anonymous: FWP_CONDITION_VALUE0_0 { uint8: 17 } } } }
fn port(key: GUID, p: u16) -> Cond { Cond { key, m: FWP_MATCH_EQUAL, v: FWP_CONDITION_VALUE0 { r#type: FWP_UINT16, Anonymous: FWP_CONDITION_VALUE0_0 { uint16: p } } } }


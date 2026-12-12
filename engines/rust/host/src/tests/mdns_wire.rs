use super::*;
use std::net::{Ipv4Addr, TcpListener};
use std::sync::{
    atomic::{AtomicPtr, AtomicUsize, Ordering},
    Mutex,
};
use windows_sys::Win32::NetworkManagement::Dns::{
    DnsServiceFreeInstance, DnsServiceResolve, DnsServiceResolveCancel, DNS_SERVICE_RESOLVE_REQUEST,
};

static DEFERRED: AtomicPtr<DNS_SERVICE_REGISTER_REQUEST> = AtomicPtr::new(ptr::null_mut());
static CANCELLED: AtomicUsize = AtomicUsize::new(0);
static FREED: AtomicUsize = AtomicUsize::new(0);

unsafe extern "system" fn defer(
    request: *const DNS_SERVICE_REGISTER_REQUEST,
    _: *mut DNS_SERVICE_CANCEL,
) -> u32 {
    DEFERRED.store(request.cast_mut(), Ordering::Release);
    DNS_REQUEST_PENDING as u32
}

unsafe extern "system" fn cancel(_: *const DNS_SERVICE_CANCEL) -> u32 {
    CANCELLED.fetch_add(1, Ordering::Relaxed);
    0
}

unsafe extern "system" fn free_copy(instance: *const DNS_SERVICE_INSTANCE) {
    drop(Box::from_raw(instance.cast_mut()));
    FREED.fetch_add(1, Ordering::Relaxed);
}

fn text(value: PWSTR) -> String {
    let length = (0..).find(|&i| unsafe { *value.add(i) } == 0).unwrap();
    String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(value, length) })
}

#[test]
fn cancelled_registration_keeps_backing_alive_for_late_sdk_callback() {
    let api = Api {
        register: defer,
        deregister: defer,
        cancel,
        free: free_copy,
    };
    let input = Input::New(Description::new("Deferred", "Fixture", 47989, None));
    let pending = submit(api, input, 0).unwrap();
    let (stop, stopped) = mpsc::channel();
    stop.send(()).unwrap();
    assert!(wait_registration(api, pending, &stopped).unwrap().is_none());
    assert_eq!(CANCELLED.load(Ordering::Relaxed), 1);
    unsafe {
        let request = DEFERRED.swap(ptr::null_mut(), Ordering::AcqRel);
        let instance = &*(*request).pServiceInstance;
        assert_eq!(
            text(instance.pszInstanceName),
            "Deferred._nvstream._tcp.local"
        );
        let callback = (*request).pRegisterCompletionCallback.unwrap();
        let context = (*request).pQueryContext;
        callback(
            0,
            context,
            Box::into_raw(Box::new(DNS_SERVICE_INSTANCE::default())),
        );
    }
    assert_eq!(FREED.load(Ordering::Relaxed), 1);
}

#[test]
fn loopback_and_ipv4_mapped_loopback_listeners_are_never_published() {
    for address in ["127.0.0.1:49153", "[::1]:49153", "[::ffff:127.0.0.1]:49153"] {
        assert!(
            Publisher::start("Loopback".into(), address.parse().unwrap())
                .unwrap()
                .is_none()
        );
    }
    assert_eq!(
        publication_address("0.0.0.0:49153".parse().unwrap()).unwrap(),
        (None, 0)
    );
    assert_eq!(
        publication_address("[::]:49153".parse().unwrap()).unwrap(),
        (None, 0)
    );
    for address in ["127.0.0.1:49153", "[::1]:49153"] {
        let address: SocketAddr = address.parse().unwrap();
        let (ip, index) = publication_address(address).unwrap();
        assert_eq!(ip, Some(address.ip()));
        assert_ne!(index, 0);
    }
}

#[derive(Debug)]
struct Observed {
    instance: String,
    host: String,
    port: u16,
}

type ResolveDispatch = Option<(usize, mpsc::Sender<Observed>)>;
static RESOLVER: Mutex<ResolveDispatch> = Mutex::new(None);
static NEXT_RESOLVE: AtomicUsize = AtomicUsize::new(1);

unsafe extern "system" fn observed(
    status: u32,
    context: *const c_void,
    instance: *const DNS_SERVICE_INSTANCE,
) {
    if !instance.is_null() {
        let copy = Registered {
            raw: instance.cast_mut(),
            free: DnsServiceFreeInstance,
        };
        if status == 0
            && !(*copy.raw).pszInstanceName.is_null()
            && !(*copy.raw).pszHostName.is_null()
        {
            let copy = &*copy.raw;
            let value = Observed {
                instance: text(copy.pszInstanceName),
                host: text(copy.pszHostName),
                port: copy.wPort,
            };
            let resolver = RESOLVER.lock().unwrap();
            if let Some((id, sender)) = &*resolver {
                if *id == context as usize {
                    let _ = sender.send(value);
                }
            }
        }
    }
}

fn resolve(name: &str, timeout: Duration) -> Option<Observed> {
    let mut query = wide(name);
    let mut cancel = DNS_SERVICE_CANCEL::default();
    let id = NEXT_RESOLVE.fetch_add(1, Ordering::Relaxed);
    let (sender, receiver) = mpsc::channel();
    *RESOLVER.lock().unwrap() = Some((id, sender));
    let request = DNS_SERVICE_RESOLVE_REQUEST {
        Version: DNS_QUERY_REQUEST_VERSION1,
        QueryName: query.as_mut_ptr(),
        pResolveCompletionCallback: Some(observed),
        pQueryContext: id as *mut c_void,
        ..Default::default()
    };
    let status = unsafe { DnsServiceResolve(&request, &mut cancel) };
    assert_eq!(
        status, DNS_REQUEST_PENDING,
        "start Windows resolve: {status}"
    );
    let value = receiver.recv_timeout(timeout).ok();
    unsafe { DnsServiceResolveCancel(&cancel) };
    *RESOLVER.lock().unwrap() = None;
    value
}

#[test]
#[ignore = "registers then removes a unique service using the Windows mDNS responder"]
fn windows_registers_resolves_and_removes_an_ephemeral_service() {
    let listener = TcpListener::bind((Ipv4Addr::UNSPECIFIED, 0)).unwrap();
    let local = listener.local_addr().unwrap();
    let name = format!("Piulink-test-{}", uuid::Uuid::new_v4().simple());
    let fqdn = format!("{name}.{SERVICE}");
    let host = format!("{}.local", machine_dns_name());
    let publisher = Publisher::start(name, local).unwrap().unwrap();
    let details =
        resolve(&fqdn, Duration::from_secs(4)).expect("Windows did not resolve the test service");
    assert!(details
        .instance
        .trim_end_matches('.')
        .eq_ignore_ascii_case(&fqdn));
    assert!(details
        .host
        .trim_end_matches('.')
        .eq_ignore_ascii_case(&host));
    assert_eq!(details.port, local.port());
    drop(publisher);
    assert!(
        resolve(&fqdn, Duration::from_secs(2)).is_none(),
        "test service still resolves after deregistration"
    );
}

use std::os::unix::ffi::OsStrExt as _;

// r[impl kiln.web.deploy.runtime]
pub(crate) fn ready() -> Result<(), String> {
    match crate::host::env_var_os(std::ffi::OsStr::new("NOTIFY_SOCKET")) {
        Some(path) => send_ready(&path),
        None => Ok(()),
    }
}

fn send_ready(path: &std::ffi::OsStr) -> Result<(), String> {
    let bytes = path.as_bytes();
    let address = match bytes.first() {
        Some(b'/') => std::os::unix::net::SocketAddr::from_pathname(std::path::Path::new(path)),
        #[cfg(target_os = "linux")]
        Some(b'@') if bytes.len() > 1 => {
            use std::os::linux::net::SocketAddrExt as _;
            std::os::unix::net::SocketAddr::from_abstract_name(bytes.get(1..).unwrap_or_default())
        }
        _ => return Err("supervisor notification socket is invalid".into()),
    }
    .map_err(|_| "supervisor notification socket is invalid")?;
    let socket = std::os::unix::net::UnixDatagram::unbound()
        .map_err(|_| "supervisor notification unavailable")?;
    socket
        .set_nonblocking(true)
        .map_err(|_| "supervisor notification unavailable")?;
    socket
        .connect_addr(&address)
        .map_err(|_| "supervisor notification failed")?;
    if socket
        .send(b"READY=1")
        .map_err(|_| "supervisor notification failed")?
        != 7
    {
        return Err("supervisor notification incomplete".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::os::unix::ffi::OsStrExt as _;

    // r[verify kiln.web.deploy.runtime.scenario.ready]
    #[test]
    fn readiness_reaches_supervisor_and_missing_supervisor_fails_closed() {
        let root = tempfile::tempdir().unwrap_or_else(|_| unreachable!());
        let path = root.path().join("notify.sock");
        let receiver =
            std::os::unix::net::UnixDatagram::bind(&path).unwrap_or_else(|_| unreachable!());
        receiver
            .set_read_timeout(Some(std::time::Duration::from_secs(1)))
            .unwrap_or_else(|_| unreachable!());
        super::send_ready(path.as_os_str()).unwrap_or_else(|_| unreachable!());
        let mut bytes = [0; 32];
        let count = receiver.recv(&mut bytes).unwrap_or_else(|_| unreachable!());
        assert_eq!(bytes.get(..count), Some(b"READY=1".as_slice()));
        assert!(super::send_ready(root.path().join("missing.sock").as_os_str()).is_err());
        assert!(super::send_ready(std::ffi::OsStr::new("relative.sock")).is_err());
        assert!(super::send_ready(std::ffi::OsStr::new("")).is_err());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn readiness_supports_systemd_abstract_socket_names() {
        use std::os::linux::net::SocketAddrExt as _;
        let root = tempfile::tempdir().unwrap_or_else(|_| unreachable!());
        let mut name = b"kiln-notify-".to_vec();
        name.extend_from_slice(root.path().as_os_str().as_bytes());
        let address = std::os::unix::net::SocketAddr::from_abstract_name(&name)
            .unwrap_or_else(|_| unreachable!());
        let receiver = std::os::unix::net::UnixDatagram::bind_addr(&address)
            .unwrap_or_else(|_| unreachable!());
        receiver
            .set_read_timeout(Some(std::time::Duration::from_secs(1)))
            .unwrap_or_else(|_| unreachable!());
        let mut path = vec![b'@'];
        path.extend(name);
        super::send_ready(std::ffi::OsStr::from_bytes(&path)).unwrap_or_else(|_| unreachable!());
        let mut bytes = [0; 32];
        let count = receiver.recv(&mut bytes).unwrap_or_else(|_| unreachable!());
        assert_eq!(bytes.get(..count), Some(b"READY=1".as_slice()));
    }
}

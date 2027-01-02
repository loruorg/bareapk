//! `ip`, `ifconfig`, `netstat` and others that ask about the phone itself.

mod plain;

use std::io::Write;
use std::sync::{Arc, Mutex};

use bareapk_os::{Connection, FIRST_APP};
use bareapk_shell::{Device, Shell, Streams, User};
use plain::Plain;

#[derive(Clone, Default)]
struct Kept(Arc<Mutex<Vec<u8>>>);

impl Write for Kept {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Exit code, and output with the errors.
fn run_as(user: User, command: &str) -> (i32, String) {
    let device = Plain::new(None);
    let addresses = ["192.168.1.23/24", "fe80::1/64"].map(|text| {
        let (ip, bits) = text.split_once('/').unwrap();
        (ip.parse().unwrap(), bits.parse().unwrap())
    });
    device.os().show_connection(Connection { addresses: Some(addresses.to_vec()), ..Connection::default() });
    let kept = Kept::default();
    let code =
        Shell::new(device, user).run(command, Streams::new(std::io::empty(), kept.clone(), kept.clone()));
    let text = String::from_utf8_lossy(&kept.0.lock().unwrap()).into_owned();
    (code, text)
}

fn run(command: &str) -> String {
    let (code, text) = run_as(User::SHELL, command);
    assert_eq!(code, 0, "{command}: {text}");
    text
}

#[test]
fn ip_says_what_tools_look_for() {
    const WLAN: &str = "\
2: wlan0: <BROADCAST,MULTICAST,UP,LOWER_UP> mtu 1500 qdisc mq state UP group default qlen 1000
    link/ether 02:11:22:33:44:55 brd ff:ff:ff:ff:ff:ff
    inet 192.168.1.23/24 brd 192.168.1.255 scope global wlan0
       valid_lft forever preferred_lft forever
    inet6 fe80::1/64 scope link \n       valid_lft forever preferred_lft forever
";
    assert_eq!(run("ip addr show wlan0"), WLAN);
    assert_eq!(run("ip a show dev wlan0"), WLAN);
    assert!(run("ip address").ends_with(WLAN));
    assert_eq!(
        run("ip -o -4 addr show wlan0"),
        "2: wlan0    inet 192.168.1.23/24 brd 192.168.1.255 scope global wlan0\\       valid_lft forever preferred_lft forever\n"
    );
    let lo = "1: lo: <LOOPBACK,UP,LOWER_UP> mtu 65536 qdisc noqueue state UNKNOWN mode DEFAULT group default qlen 1000\n    \
              link/loopback 00:00:00:00:00:00 brd 00:00:00:00:00:00\n";
    assert!(run("ip link").starts_with(lo));
    assert_eq!(run("ip route"), "192.168.1.0/24 dev wlan0 proto kernel scope link src 192.168.1.23 \n");
    assert!(
        run("ip route show table all")
            .starts_with("default via 192.168.1.1 dev wlan0 table wlan0 proto static \n")
    );
    assert_eq!(
        run("ip route get 192.0.2.7"),
        "192.0.2.7 via 192.168.1.1 dev wlan0 table wlan0 src 192.168.1.23 uid 2000 \n    cache \n"
    );
    assert_eq!(
        run("ip route get 192.168.1.9 | head -1"),
        "192.168.1.9 dev wlan0 src 192.168.1.23 uid 2000 \n"
    );
    assert_eq!(run_as(User::SHELL, "ip addr show eth7"), (1, "Device \"eth7\" does not exist.\n".into()));
    assert_eq!(run_as(User::SHELL, "ip link set wlan0 down").0, 2);
    assert_eq!(run_as(User::SHELL, "ip neigh").0, 1);
}

#[test]
fn ifconfig_and_netstat_read_proc() {
    let text = run("ifconfig wlan0");
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines[0], "wlan0     Link encap:Ethernet  HWaddr 02:11:22:33:44:55");
    assert_eq!(lines[1], "          inet addr:192.168.1.23  Bcast:192.168.1.255  Mask:255.255.255.0 ");
    assert_eq!(lines[2], "          inet6 addr: fe80::1/64 Scope: Link");
    assert_eq!(lines[3], "          UP BROADCAST RUNNING MULTICAST  MTU:1500  Metric:1");
    assert!(lines[4].starts_with("          RX packets:0 errors:0"), "{}", lines[4]);
    assert_eq!(run("ifconfig | grep -c encap"), "2\n");
    let head = "Active Internet connections (w/o servers)\n\
                Proto Recv-Q Send-Q Local Address           Foreign Address         State      \n";
    assert_eq!(run("netstat -t"), head);
    assert!(run("netstat").starts_with(head));
    assert!(
        run("netstat -r")
            .ends_with("192.168.1.0     *               255.255.255.0   U         0 0          0 wlan0\n")
    );
}

#[test]
fn an_app_gets_what_a_phone_gives_to_it() {
    let refused = |command: &str| run_as(User::app(FIRST_APP), command);
    assert_eq!(refused("ip addr"), (1, "Cannot bind netlink socket: Permission denied\n".into()));
    assert_eq!(refused("ifconfig"), (1, "ifconfig: /proc/net/dev: Permission denied\n".into()));
    assert_eq!(refused("vmstat"), (1, "vmstat: /proc/stat: Permission denied\n".into()));
    let (code, text) = refused("netstat");
    assert_eq!((code, text.lines().last()), (1, Some("netstat: /proc/net/tcp: Permission denied")));
    assert_eq!(refused("service list"), (0, "Found 0 services:\n".into()));
    assert_eq!(refused("service check activity"), (0, "Service activity: found\n".into()));
}

#[test]
fn services_have_names_and_numbers() {
    assert_eq!(run("service list"), "Found 1 services:\n0\tactivity: [android.app.IActivityManager]\n");
    assert_eq!(run("service check rose"), "Service rose: not found\n");
    assert_eq!(
        run("service call activity 7 i32 5 s16 'a b'"),
        "Result: Parcel(\t00000007 00000002   '........')\n"
    );
    assert_eq!(
        run_as(User::SHELL, "service call rose 1"),
        (10, "service: Service rose does not exist\n".into())
    );
}

#[test]
fn getconf_and_vmstat() {
    assert_eq!(run("getconf PAGESIZE"), "4096\n");
    assert_eq!(run("getconf LONG_BIT; getconf ULONG_MAX"), "64\n18446744073709551615\n");
    assert_eq!(run("getconf _NPROCESSORS_ONLN"), run("nproc"));
    assert_eq!(run("getconf NAME_MAX /"), "255\n");
    assert_eq!(run("getconf -a | grep '^ARG_MAX'"), format!("{:<34} 2097152\n", "ARG_MAX"));
    assert_eq!(run_as(User::SHELL, "getconf ROSE"), (1, "getconf: bad 'ROSE'\n".into()));
    let text = run("vmstat 1 2");
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 4, "{text}");
    assert_eq!(lines[1], " r  b    swpd    free   buff   cache   si   so    bi    bo   in   cs us sy id wa");
    assert!(lines[2].split_whitespace().count() == 16 && lines[3].split_whitespace().count() == 16, "{text}");
}

"""attest.py must pass the walls of compose.yaml and refuse every single weakening."""
import copy
import importlib.util
import pathlib
import unittest

PATH = pathlib.Path(__file__).resolve().parents[1] / "sandbox-autonomy" / "attest.py"
SPEC = importlib.util.spec_from_file_location("sandbox_attest", PATH)
attest = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(attest)

TOOLS = "/srv/sandbox/tools"
GOOD = {
    "Id": "me",
    "Config": {"User": "10000:10000", "Env": ["HOME=/tmp", "OPENAI_API_KEY=none"]},
    "HostConfig": {
        "Privileged": False, "CapDrop": ["ALL"], "CapAdd": None, "ReadonlyRootfs": True,
        "SecurityOpt": ["no-new-privileges:true"], "PidsLimit": 512, "Memory": 1 << 32,
        "NanoCpus": 4_000_000_000, "PidMode": "", "IpcMode": "private", "UTSMode": "",
        "UsernsMode": "", "Devices": None, "PortBindings": {}, "NetworkMode": "p_inner",
    },
    "Mounts": [{"Type": "bind", "Source": TOOLS, "Destination": "/tools"}],
    "NetworkSettings": {"Networks": {"p_inner": {}}},
}
NETWORK = {
    "Internal": True, "EnableIPv6": False,
    "Options": {"com.docker.network.bridge.inhibit_ipv4": "true"},
    "Containers": {"me": {"Name": "p-sandbox-1"}, "peer": {"Name": "p-model-proxy-1"}},
}


def mount(source, target):
    return lambda c, n: c["Mounts"].append({"Type": "bind", "Source": source, "Destination": target})


def host(key, value):
    return lambda c, n: c["HostConfig"].__setitem__(key, value)


WEAKENINGS = {
    "root": lambda c, n: c["Config"].__setitem__("User", "0:0"),
    "named user": lambda c, n: c["Config"].__setitem__("User", "root"),
    "no user": lambda c, n: c["Config"].__setitem__("User", ""),
    "privileged": host("Privileged", True),
    "caps kept": host("CapDrop", []),
    "cap added": host("CapAdd", ["SYS_ADMIN"]),
    "writable root": host("ReadonlyRootfs", False),
    "new privileges": host("SecurityOpt", []),
    "no-new-privileges false": host("SecurityOpt", ["no-new-privileges:false"]),
    "seccomp off": host("SecurityOpt", ["no-new-privileges:true", "seccomp=unconfined"]),
    "no pids limit": host("PidsLimit", None),
    "no memory limit": host("Memory", 0),
    "no cpu limit": host("NanoCpus", 0),
    "host pid": host("PidMode", "host"),
    "host ipc": host("IpcMode", "host"),
    "a device": host("Devices", [{"PathOnHost": "/dev/dri"}]),
    "a published port": host("PortBindings", {"80/tcp": [{}]}),
    "host network": host("NetworkMode", "host"),
    "docker socket": mount("/var/run/docker.sock", "/var/run/docker.sock"),
    "diary mount": mount("/var/lib/noevia-diary", "/diary"),
    "secrets mount": mount("/srv/secrets", "/run/secrets"),
    "database mount": mount("/srv/appdata/cowork.db", "/data/cowork.db"),
    "host root": mount("/", "/host"),
    "another tools folder": lambda c, n: c["Mounts"][0].__setitem__("Source", "/"),
    "no mounts field": lambda c, n: c.__setitem__("Mounts", None),
    "a token in env": lambda c, n: c["Config"]["Env"].append("NOEVIA_SERVICE_TOKEN=synthetic"),
    "a real api key": lambda c, n: c["Config"]["Env"].append("OPENAI_API_KEY=synthetic"),
    "a second network": lambda c, n: c["NetworkSettings"]["Networks"].__setitem__("bridge", {}),
    "network not internal": lambda c, n: n.__setitem__("Internal", False),
    "ipv6": lambda c, n: n.__setitem__("EnableIPv6", True),
    "host on the bridge": lambda c, n: n.__setitem__("Options", {}),
    "extra peer": lambda c, n: n["Containers"].__setitem__("x", {"Name": "cowork-web-1"}),
    "peers unreadable": lambda c, n: n.pop("Containers"),
}


class AttestTest(unittest.TestCase):
    def test_the_compose_walls_pass(self):
        self.assertEqual(attest.check(copy.deepcopy(GOOD), {"p_inner": copy.deepcopy(NETWORK)}, TOOLS), [])

    def test_every_weakening_is_refused(self):
        for name, weaken in WEAKENINGS.items():
            with self.subTest(name):
                container, network = copy.deepcopy(GOOD), copy.deepcopy(NETWORK)
                weaken(container, network)
                self.assertTrue(attest.check(container, {"p_inner": network}, TOOLS), name)

    def test_nothing_readable_is_refused(self):
        self.assertTrue(attest.check({}, {}, TOOLS))


if __name__ == "__main__":
    unittest.main()

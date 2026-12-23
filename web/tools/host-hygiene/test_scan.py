#!/usr/bin/env python3
"""Unit tests for scan.py. Every private-looking value is built at run time from parts,
so this file itself carries no literal address, host name or home path."""
import os
import re
import subprocess
import sys
import tempfile
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import scan  # noqa: E402

SCAN = os.path.join(HERE, "scan.py")
ZERO = "0" * 40


def ip(*parts):
    return ".".join(str(p) for p in parts)


def dns(label, suffix):
    return label + "." + suffix


def mk(text):
    # '@@' stands for the marker keyword, so this file has no literal marker of its own
    return text.replace("@@", "host-" + "hygiene:")


def deny_rx(names):
    return re.compile(
        r"(?<![A-Za-z0-9_])(?:%s)(?![A-Za-z0-9_])" % "|".join(re.escape(d) for d in names), re.I)


def scanner(deny=None, allow=None):
    return scan.Scanner(deny_rx(deny) if deny else None, allow or [])


def rules(line, **kw):
    found, _ = scanner(**kw).scan_line("f.txt", mk(line), None)
    return sorted(r for r, _ in found)


class RuleTests(unittest.TestCase):
    def test_private_ipv4_ranges(self):
        for addr in (ip(10, 0, 0, 1), ip(10, 255, 255, 255), ip(172, 16, 0, 1),
                     ip(172, 31, 255, 255), ip(192, 168, 0, 1), ip(192, 168, 255, 255)):
            self.assertEqual(rules("host=" + addr), ["private-ipv4"], addr)

    def test_private_ipv4_boundaries(self):
        for addr in (ip(172, 15, 0, 1), ip(172, 32, 0, 1), ip(192, 167, 0, 1),
                     ip(192, 169, 0, 1), ip(11, 0, 0, 1), ip(9, 255, 255, 255)):
            self.assertEqual(rules("host=" + addr), [], addr)

    def test_cgnat_tailnet_boundaries(self):
        self.assertEqual(rules(ip(100, 63, 255, 255)), [])
        self.assertEqual(rules(ip(100, 64, 0, 0)), ["cgnat-tailnet"])
        self.assertEqual(rules(ip(100, 127, 255, 255)), ["cgnat-tailnet"])
        self.assertEqual(rules(ip(100, 128, 0, 0)), [])

    def test_link_local_and_ula(self):
        self.assertEqual(rules(ip(169, 254, 1, 1)), ["link-local-ula"])
        self.assertEqual(rules(ip(169, 253, 1, 1)), [])
        self.assertEqual(rules("addr " + ":".join(["fd7a", "115c", "a1e0", "", "1"])), ["link-local-ula"])
        self.assertEqual(rules("addr " + ":".join(["FD7A", "115C", "A1E0", "", "1"])), ["link-local-ula"])
        self.assertEqual(rules("addr " + ":".join(["fe80", "", "1"])), ["link-local-ula"])
        self.assertEqual(rules("addr " + ":".join(["2001", "db8", "", "1"])), [])

    def test_ipv4_mapped_ipv6_both_forms(self):
        self.assertEqual(rules("a " + "::ffff:" + ip(10, 0, 0, 1)), ["private-ipv4"])
        self.assertEqual(rules("a " + "::ffff:" + ":".join(["0a00", "0001"])), ["private-ipv4"])
        self.assertEqual(rules("a " + "::ffff:" + ip(8, 8, 8, 8)), [])

    def test_dotted_octal_widths(self):
        self.assertEqual(rules("a " + ip("0012", 0, 0, 1)), ["private-ipv4"])
        self.assertEqual(rules("a " + ip("0300", "0250", 0, 1)), ["private-ipv4"])

    def test_dot_account_name(self):
        self.assertEqual(rules("cd /home/" + ".fixture" + "/workspace"), ["home-path"])
        self.assertEqual(rules("cd /home/.."), [])

    def test_zero_padded_and_octal_forms(self):
        self.assertEqual(rules("a " + ip("010", 0, 0, 1)), ["private-ipv4"])
        self.assertEqual(rules("a " + ip("0192", "0168", 0, 1)), ["private-ipv4"])  # decimal reading, conservative
        self.assertEqual(rules("a " + ip(10, 0, 0, 999)), [])

    def test_public_loopback_and_documentation_ranges_pass(self):
        for addr in (ip(8, 8, 8, 8), ip(127, 0, 0, 1), ip(0, 0, 0, 0), ip(192, 0, 2, 7),
                     ip(198, 51, 100, 7), ip(203, 0, 113, 7)):
            self.assertEqual(rules("ip " + addr), [], addr)

    def test_prefixes_do_not_hide_an_address(self):
        self.assertEqual(rules("pkg v" + ip(10, 2, 3, 4)), ["private-ipv4"])
        self.assertEqual(rules("x." + ip(10, 2, 3, 4)), ["private-ipv4"])
        self.assertEqual(rules("ip=" + ip(10, 0, 0, 1) + "."), ["private-ipv4"])
        self.assertEqual(rules("http://u:p@" + ip(10, 0, 0, 1) + ":8080/x"), ["private-ipv4"])

    def test_longer_dotted_numbers_do_not_trip(self):
        self.assertEqual(rules("version " + ip(1, 10, 0, 0, 1)), [])
        self.assertEqual(rules("ip " + ip(10, 0, 0, 1) + ".5"), [])

    def test_local_hostnames(self):
        for suf in ("local", "lan", "home", "internal", "home.arpa", "ts.net"):
            self.assertEqual(rules("ssh " + dns("box-1", suf)), ["local-hostname"], suf)
        self.assertEqual(rules("ssh " + dns("box-1.tailabc", "ts.net")), ["local-hostname"])
        self.assertEqual(rules("ssh " + dns("BOX", "LAN") + ":22"), ["local-hostname"])
        self.assertEqual(rules("ssh " + dns("box", "lan") + "."), ["local-hostname"])
        # no automatic exemption for names that look like code
        self.assertEqual(rules("ssh " + dns("config", "local")), ["local-hostname"])
        self.assertEqual(rules("ssh " + dns("self", "local")), ["local-hostname"])

    def test_hostname_negatives(self):
        self.assertEqual(rules("x = threading" + ".lo" + "cal()"), [])
        self.assertEqual(rules("mod" + ".inter" + "nal.thing"), [])
        self.assertEqual(rules("ssh " + dns("box", "example.com")), [])
        self.assertEqual(rules("ssh " + dns("box", "locality")), [])

    def test_home_paths(self):
        for tpl in ("/home/%s/code", "/Users/%s/code", "C:\\Users\\%s\\code", "C:/users/%s/code",
                    "/home/%s", "/home/%s:/bin", "PATH=/home/%s:/x"):
            self.assertEqual(rules("cd " + tpl % "alice"), ["home-path"], tpl)

    def test_real_looking_accounts_are_not_exempt(self):
        for name in ("node", "app", "dev", "deploy", "ci"):
            self.assertEqual(rules("cd /home/" + name + "/x"), ["home-path"], name)

    def test_home_path_placeholders_pass(self):
        for name in ("<user>", "$USER", "${USER}", "runner", "user", "username", "root", "example"):
            self.assertEqual(rules("cd /home/" + name + "/x"), [], name)
            self.assertEqual(rules("cd /Users/" + name + "/x"), [], name)

    def test_denylist(self):
        d = ["testhost-alpha", "testhost-beta"]
        self.assertEqual(rules("ssh testhost-alpha now", deny=d), ["denylist"])
        self.assertEqual(rules("ssh TESTHOST-BETA.example", deny=d), ["denylist"])
        self.assertEqual(rules("ssh testhost-alphabet", deny=d), [])
        self.assertEqual(rules("ssh xtesthost-alpha", deny=d), [])
        self.assertEqual(rules("ssh testhost-alpha", deny=None), [])

    def test_very_long_lines_are_chunked_not_skipped(self):
        line = "a" * 50000 + " " + ip(10, 0, 0, 1) + " " + "b" * 50000
        self.assertEqual(rules(line), ["private-ipv4"])
        line = "a" * (scan.CHUNK - 3) + ip(10, 0, 0, 1)
        self.assertEqual(rules(line), ["private-ipv4"])

    def test_masking_never_shows_full_match(self):
        self.assertNotIn("168", scan.mask("private-ipv4", ip(192, 168, 1, 5)))
        self.assertEqual(scan.mask("denylist", "testhost-alpha"), "***")
        self.assertEqual(scan.mask("local-hostname", dns("box-1", "lan")), "***.lan")
        self.assertEqual(scan.mask("home-path", "alice"), "/***/")

    def test_redact_masks_paths(self):
        s = scanner(deny=["testhost-alpha"])
        self.assertNotIn("testhost-alpha", s.redact("docs/testhost-alpha/notes.md"))
        self.assertNotIn("alice", s.redact("x /home/" + "alice" + "/y"))


class MarkerTests(unittest.TestCase):
    def test_marker_with_reason_allows_that_rule(self):
        line = "x = '%s'  # @@ allow private-ipv4 -- documented fixture" % ip(10, 0, 0, 1)
        self.assertEqual(rules(line), [])

    def test_marker_without_reason_fails(self):
        for tail in ("allow private-ipv4", "allow private-ipv4 --"):
            line = "x = '%s'  # @@ %s" % (ip(10, 0, 0, 1), tail)
            self.assertEqual(rules(line), ["bad-allow-marker", "private-ipv4"], tail)

    def test_marker_for_other_rule_does_not_help(self):
        line = "x = '%s'  # @@ allow home-path -- fixture" % ip(10, 0, 0, 1)
        self.assertEqual(rules(line), ["private-ipv4"])

    def test_denylist_cannot_be_allowed(self):
        line = "testhost-alpha  # @@ allow denylist -- nope"
        self.assertEqual(rules(line, deny=["testhost-alpha"]), ["bad-allow-marker", "denylist"])

    def test_unknown_rule_in_marker_fails(self):
        self.assertEqual(rules("# @@ allow nonsense -- why not"), ["bad-allow-marker"])

    def test_html_block_and_sql_comment_markers(self):
        a = ip(10, 0, 0, 1)
        self.assertEqual(rules("%s <!-- @@ allow private-ipv4 -- doc example -->" % a), [])
        self.assertEqual(rules("x = '%s'; /* @@ allow private-ipv4 -- doc example */" % a), [])
        self.assertEqual(rules("%s -- @@ allow private-ipv4 -- doc example" % a), [])

    def test_marker_text_in_a_string_is_not_a_waiver(self):
        a = ip(10, 0, 0, 1)
        self.assertEqual(rules('x = "%s @@ allow private-ipv4 -- sneaky"' % a), ["private-ipv4"])
        self.assertEqual(rules('x = "%s # @@ allow private-ipv4 -- sneaky"' % a), ["private-ipv4"])
        self.assertEqual(rules("x = '%s' # @@ allow private-ipv4 -- real comment" % a), [])
        self.assertEqual(rules('x = "it\'s" + "%s"  # @@ allow private-ipv4 -- real comment' % a), [])

    def test_allow_next_line_and_context_line(self):
        s = scanner()
        found, nm = s.scan_line("f", mk("# @@ allow-next-line private-ipv4 -- fixture"), None)
        self.assertEqual((found, nm), ([], {"private-ipv4"}))
        found, _ = s.scan_line("f", "addr " + ip(10, 0, 0, 1), nm)
        self.assertEqual(found, [])
        found, _ = s.scan_line("f", "addr " + ip(10, 0, 0, 1), None)
        self.assertEqual([r for r, _ in found], ["private-ipv4"])
        # a context line only carries the marker, it is never itself reported
        found, nm = s.scan_line("f", mk(ip(10, 0, 0, 1) + " # @@ allow-next-line private-ipv4 -- fixture"), None, check=False)
        self.assertEqual((found, nm), ([], {"private-ipv4"}))

    def test_file_allowlist(self):
        s = scanner(allow=[("fixtures/*.json", "private-ipv4")])
        self.assertEqual(s.scan_line("fixtures/b.json", ip(10, 0, 0, 1), None)[0], [])
        self.assertEqual(len(s.scan_line("other/b.json", ip(10, 0, 0, 1), None)[0]), 1)

    def test_allowlist_parsing_rules(self):
        self.assertEqual(scan.parse_allowlist("# c\n\nfixtures/*.json private-ipv4 recorded sample\n"),
                         [("fixtures/*.json", "private-ipv4")])
        for bad in ("fixtures/*.json private-ipv4\n",          # no reason
                    "* private-ipv4 because\n",                 # bare wildcard
                    "*.json private-ipv4 because\n",            # no directory prefix
                    "fixtures/*.json denylist because\n",       # not allowable
                    "a/* private-ipv4 because\n"):              # prefix too short
            with self.assertRaises(SystemExit) as cm:
                scan.parse_allowlist(bad)
            self.assertEqual(cm.exception.code, 2, bad)


class DiffParserTests(unittest.TestCase):
    def events(self, text):
        return list(scan.iter_diff(text.encode().splitlines(True)))

    def test_plus_lines_inside_content_are_content(self):
        diff = "commit:abc\ndiff --git a/x b/x\n--- a/x\n+++ b/x\n@@ -0,0 +1,2 @@\n+++ inner\n+ok\n"
        lines = [e for e in self.events(diff) if e[0] == "line"]
        self.assertEqual([(e[2], e[3]) for e in lines], [(1, "++ inner"), (2, "ok")])

    def test_path_with_space_quote_and_tab(self):
        diff = ('diff --git a/a b.txt b/a b.txt\n--- a/a b.txt\t\n+++ b/a b.txt\t\n@@ -0,0 +1 @@\n+x\n')
        self.assertEqual([e[1] for e in self.events(diff) if e[0] == "line"], ["a b.txt"])
        diff = 'diff --git "a/q\\"x" "b/q\\"x"\n--- "a/q\\"x"\n+++ "b/q\\"x"\n@@ -0,0 +1 @@\n+x\n'
        self.assertEqual([e[1] for e in self.events(diff) if e[0] == "line"], ['q"x'])

    def test_commit_after_headerless_diff_block_is_seen(self):
        diff = "commit:a\ndiff --git a/x b/y\nsimilarity index 100%\nrename from x\nrename to y\ncommit:b\n"
        kinds = [e[0] for e in self.events(diff)]
        self.assertEqual(kinds.count("commit"), 2)

    def test_combined_diff_only_new_lines_count(self):
        diff = ("commit:m\ndiff --cc f\n--- a/f\n+++ b/f\n@@@ -1,2 -1,2 +1,3 @@@\n"
                " +from-second-parent\n++brand-new\n  context\n")
        lines = [e for e in self.events(diff) if e[0] == "line"]
        self.assertEqual([(e[2], e[3], e[4]) for e in lines],
                         [(1, "from-second-parent", False), (2, "brand-new", True), (3, "context", False)])


class GitTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.repo = os.path.join(self.tmp.name, "r")
        os.mkdir(self.repo)
        self.env = dict(os.environ)
        for k in ("CI", "GITHUB_ACTIONS", "HOST_DENYLIST", "HOST_DENYLIST_FILE", "HOST_HYGIENE_REQUIRE"):
            self.env.pop(k, None)
        self.env["HOME"] = self.tmp.name
        self.git("init", "-q", "-b", "main")
        self.git("config", "user.email", "t@example.com")
        self.git("config", "user.name", "t")
        self.git("config", "commit.gpgsign", "false")
        self.write("README", "clean\n")
        self.git("add", "-A")
        self.git("commit", "-q", "-m", "init")
        self.deny = os.path.join(self.tmp.name, "deny.txt")
        with open(self.deny, "w") as fh:
            fh.write("# comment\n\ntesthost-alpha\n")

    def tearDown(self):
        self.tmp.cleanup()

    def git(self, *a, check=True):
        return subprocess.run(["git", "-C", self.repo, *a], check=check, env=self.env,
                              stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True).stdout

    def write(self, name, text, mode="w"):
        p = os.path.join(self.repo, name)
        os.makedirs(os.path.dirname(p), exist_ok=True)
        with open(p, mode) as fh:
            fh.write(text)

    def commit(self, msg="c"):
        self.git("add", "-A")
        self.git("commit", "-q", "-m", msg, "--no-verify")
        return self.git("rev-parse", "HEAD").strip()

    def run_scan(self, *args, stdin=None, env=None, deny=True):
        e = dict(self.env)
        e.update(env or {})
        base = [sys.executable, SCAN, "-C", self.repo]
        if deny:
            base += ["--denylist-file", self.deny]
        r = subprocess.run(base + list(args), input=stdin, env=e,
                           stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        return r.returncode, r.stdout, r.stderr

    # ---- staged -------------------------------------------------------------
    def test_staged_blocks_added_leak_only(self):
        self.write("a.txt", "see " + ip(10, 1, 2, 3) + "\n")
        self.git("add", "a.txt")
        rc, out, _ = self.run_scan("--staged")
        self.assertEqual(rc, 1)
        self.assertIn("a.txt:1: private-ipv4", out)
        self.assertNotIn(ip(10, 1, 2, 3), out)

    def test_staged_removal_and_untouched_old_leak_are_fine(self):
        self.write("a.txt", "see " + ip(10, 1, 2, 3) + "\n")
        self.commit("bad")
        self.write("b.txt", "fine\n")
        self.git("add", "b.txt")
        self.assertEqual(self.run_scan("--staged")[0], 0)
        self.write("a.txt", "see nothing\n")
        self.git("add", "a.txt")
        self.assertEqual(self.run_scan("--staged")[0], 0)

    def test_plus_prefixed_added_line_still_scanned(self):
        self.write("a.txt", "++ " + ip(10, 1, 2, 3) + "\n")
        self.git("add", "a.txt")
        self.assertEqual(self.run_scan("--staged")[0], 1)

    def test_lockfile_sourcemap_and_binary_content_are_scanned(self):
        self.write("yarn.lock", "x " + ip(10, 1, 2, 3) + "\n")
        self.write("app.js.map", "x " + ip(10, 1, 2, 4) + "\n")
        self.write("blob.bin", b"\0\0" + ip(10, 1, 2, 5).encode() + b"\0", mode="wb")
        self.git("add", "-A")
        rc, out, _ = self.run_scan("--staged")
        self.assertEqual(rc, 1)
        for name in ("yarn.lock", "app.js.map", "blob.bin"):
            self.assertIn(name, out)

    def test_symlink_target_is_scanned(self):
        os.symlink("/home/" + "alice" + "/x", os.path.join(self.repo, "lnk"))
        self.git("add", "lnk")
        rc, out, _ = self.run_scan("--staged")
        self.assertEqual(rc, 1)
        self.assertIn("home-path", out)

    def test_new_path_name_is_scanned_and_masked(self):
        self.write("docs/testhost-alpha-notes.md", "harmless\n")
        self.git("add", "-A")
        rc, out, _ = self.run_scan("--staged")
        self.assertEqual(rc, 1)
        self.assertIn("denylist", out)
        self.assertNotIn("testhost-alpha", out)

    def test_path_with_spaces_and_allowlist_from_index(self):
        self.write("tools/host-hygiene/allowlist.txt", "fixtures/*.json private-ipv4 recorded sample\n")
        self.write("fixtures/a b.json", '{"a": "%s"}\n' % ip(10, 0, 0, 1))
        self.git("add", "-A")
        rc, out, _ = self.run_scan("--staged")
        self.assertEqual((rc, out), (0, ""))
        # an unstaged edit of the allowlist cannot change the staged result
        self.write("tools/host-hygiene/allowlist.txt", "")
        self.assertEqual(self.run_scan("--staged")[0], 0)
        self.git("add", "-A")
        self.assertEqual(self.run_scan("--staged")[0], 1)

    def test_unchanged_next_line_marker_is_seen_through_context(self):
        self.write("a.py", mk("# @@ allow-next-line private-ipv4 -- fixture\nx = 1\n"))
        self.commit()
        self.write("a.py", mk("# @@ allow-next-line private-ipv4 -- fixture\nx = '%s'\n" % ip(10, 0, 0, 1)))
        self.git("add", "a.py")
        self.assertEqual(self.run_scan("--staged")[0], 0)

    # ---- ranges, pushes -----------------------------------------------------
    def test_diff_scans_every_commit_even_if_the_value_is_removed_later(self):
        self.git("checkout", "-q", "-b", "topic")
        self.write("a.txt", "x " + ip(100, 70, 1, 1) + "\n")
        self.commit("add")
        self.write("a.txt", "clean\n")
        self.commit("remove")
        rc, out, _ = self.run_scan("--diff", "main..topic")
        self.assertEqual(rc, 1)
        self.assertIn("cgnat-tailnet", out)
        self.assertEqual(self.run_scan("--diff", "main..main")[0], 0)

    def test_merge_resolution_additions_are_scanned(self):
        self.write("f.txt", "base\n")
        self.commit("base")
        self.git("checkout", "-q", "-b", "side")
        self.write("f.txt", "side\n")
        self.commit("side")
        self.git("checkout", "-q", "main")
        self.write("f.txt", "main\n")
        self.commit("main")
        self.git("merge", "side", check=False)
        self.write("f.txt", "resolved " + ip(10, 3, 3, 3) + "\n")
        self.git("add", "-A")
        self.git("commit", "-q", "-m", "merge", "--no-verify")
        rc, out, _ = self.run_scan("--diff", "HEAD~1..HEAD")
        self.assertEqual(rc, 1)
        self.assertIn("f.txt", out)

    def test_commit_message_is_scanned(self):
        self.git("checkout", "-q", "-b", "topic")
        self.write("a.txt", "fine\n")
        self.commit("deploy to testhost-alpha tonight")
        rc, out, _ = self.run_scan("--diff", "main..topic")
        self.assertEqual(rc, 1)
        self.assertIn("message", out)
        self.assertNotIn("testhost-alpha", out)

    def _commit_with_meta(self, msg, author_name, author_email, committer_name=None, committer_email=None):
        env = dict(self.env)
        env["GIT_AUTHOR_NAME"] = author_name
        env["GIT_AUTHOR_EMAIL"] = author_email
        env["GIT_COMMITTER_NAME"] = committer_name if committer_name is not None else author_name
        env["GIT_COMMITTER_EMAIL"] = committer_email if committer_email is not None else author_email
        self.git("add", "-A")
        subprocess.run(
            ["git", "-C", self.repo, "commit", "-q", "-m", msg, "--no-verify"],
            check=True, env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
        )
        return self.git("rev-parse", "HEAD").strip()

    def test_diff_commit_metadata_noreply_email_passes(self):
        self.git("checkout", "-q", "-b", "topic-noreply")
        self.write("a.txt", "fine\n")
        self._commit_with_meta(
            "clean change",
            "Example User",
            "123456+example-user@users.noreply.github.com",
        )
        rc, out, err = self.run_scan("--diff", "main..topic-noreply")
        self.assertEqual(rc, 0, out + err)

    def test_diff_commit_metadata_ts_net_email_fails(self):
        self.git("checkout", "-q", "-b", "topic-tsnet")
        self.write("a.txt", "fine\n")
        bad_host = dns("laptop", "ts.net")
        self._commit_with_meta(
            "clean change",
            "Example User",
            "dev@" + bad_host,
        )
        rc, out, err = self.run_scan("--diff", "main..topic-tsnet")
        self.assertEqual(rc, 1)
        self.assertIn("author-email", out)
        self.assertIn("local-hostname", out)
        self.assertNotIn(bad_host, out + err)

    def test_diff_commit_metadata_host_style_email_fails(self):
        cases = (
            ("local", "dev@" + dns("workstation", "local"), "local-hostname"),
            ("lan", "dev@" + dns("mini-box", "lan"), "local-hostname"),
            ("priv-ip", "dev@" + ip(192, 168, 1, 20), "private-ipv4"),
            ("deny", "dev@testhost-alpha", "denylist"),
        )
        for label, email, rule in cases:
            with self.subTest(label=label):
                branch = "topic-meta-" + label
                self.git("checkout", "-q", "-b", branch, "main")
                self.write("a.txt", "fine-%s\n" % label)
                self._commit_with_meta("clean change", "Example User", email)
                rc, out, err = self.run_scan("--diff", "main.." + branch)
                self.assertEqual(rc, 1, out + err)
                self.assertIn("author-email", out)
                self.assertIn(rule, out)
                self.assertNotIn(email.split("@", 1)[1], out + err)

    def test_diff_commit_metadata_committer_and_name_are_scanned(self):
        self.git("checkout", "-q", "-b", "topic-committer")
        self.write("a.txt", "fine\n")
        bad_host = dns("builder", "ts.net")
        self._commit_with_meta(
            "clean change",
            "Build on testhost-alpha",
            "123456+example-user@users.noreply.github.com",
            committer_name="Example Committer",
            committer_email="bot@" + bad_host,
        )
        rc, out, err = self.run_scan("--diff", "main..topic-committer")
        self.assertEqual(rc, 1)
        self.assertIn("author-name", out)
        self.assertIn("denylist", out)
        self.assertIn("committer-email", out)
        self.assertIn("local-hostname", out)
        self.assertNotIn("testhost-alpha", out + err)
        self.assertNotIn(bad_host, out + err)

    def test_diff_commit_metadata_empty_range_passes(self):
        rc, out, err = self.run_scan("--diff", "main..main")
        self.assertEqual(rc, 0, out + err)

    def test_diff_commit_metadata_merge_commit_is_scanned(self):
        self.git("checkout", "-q", "-b", "side-meta", "main")
        self.write("side.txt", "clean\n")
        self.commit("side commit")
        self.git("checkout", "-q", "main")
        self.write("main.txt", "clean\n")
        self.commit("main commit")
        self.git("merge", "--no-ff", "--no-commit", "side-meta")
        bad_host = dns("merger", "local")
        self._commit_with_meta(
            "merge side-meta",
            "Example User",
            "123456+example-user@users.noreply.github.com",
            committer_name="Merge Bot",
            committer_email="bot@" + bad_host,
        )
        rc, out, err = self.run_scan("--diff", "HEAD~1..HEAD")
        self.assertEqual(rc, 1, out + err)
        self.assertIn("committer-email", out)
        self.assertIn("local-hostname", out)
        self.assertNotIn(bad_host, out + err)

    def test_diff_commit_metadata_allowlist_and_inline_marker_cannot_bypass(self):
        self.write(
            "tools/host-hygiene/allowlist.txt",
            "commit/* local-hostname try bypass\n"
            "commit-metadata local-hostname try bypass\n"
            "commit/* private-ipv4 try bypass\n",
        )
        self.commit("add allowlist entries")
        self.git("checkout", "-q", "-b", "topic-bypass", "main")
        self.write("a.txt", "clean\n")
        bad_host = dns("sneak", "local")
        bad_ip = ip(10, 4, 4, 4)
        self._commit_with_meta(
            "clean change",
            mk("Example # @@ allow local-hostname -- try bypass"),
            "dev@" + bad_host,
            committer_name="Example Committer",
            committer_email="dev@" + bad_ip,
        )
        rc, out, err = self.run_scan("--diff", "main..topic-bypass")
        self.assertEqual(rc, 1, out + err)
        self.assertIn("author-email", out)
        self.assertIn("local-hostname", out)
        self.assertIn("committer-email", out)
        self.assertIn("private-ipv4", out)
        self.assertNotIn(bad_host, out + err)
        self.assertNotIn(bad_ip, out + err)

    def test_push_scans_commit_metadata(self):
        self.git("checkout", "-q", "-b", "topic-push-meta", "main")
        self.write("a.txt", "clean\n")
        bad_host = dns("pushbox", "ts.net")
        head = self._commit_with_meta(
            "clean change",
            "Example User",
            "dev@" + bad_host,
        )
        base = self.git("rev-parse", "main").strip()
        rc, out, err = self.run_scan(
            "--push",
            stdin="refs/heads/topic-push-meta %s refs/heads/topic-push-meta %s\n" % (head, base),
        )
        self.assertEqual(rc, 1, out + err)
        self.assertIn("author-email", out)
        self.assertIn("local-hostname", out)
        self.assertNotIn(bad_host, out + err)

    def test_diff_spec_validation(self):
        for bad in ("main", "main...topic"):
            self.assertEqual(self.run_scan("--diff", bad)[0], 2, bad)

    def test_push_catches_no_verify_commit_and_masks(self):
        self.git("checkout", "-q", "-b", "topic")
        self.write("a.txt", "host testhost-alpha here\n")
        head = self.commit()
        base = self.git("rev-parse", "main").strip()
        rc, out, _ = self.run_scan("--push", stdin="refs/heads/topic %s refs/heads/topic %s\n" % (head, base))
        self.assertEqual(rc, 1)
        self.assertIn("denylist: ***", out)
        self.assertNotIn("testhost-alpha", out)

    def bare(self, name):
        path = os.path.join(self.tmp.name, name)
        subprocess.run(["git", "init", "-q", "--bare", "-b", "main", path], check=True, env=self.env)
        return path

    def host_line(self):
        return "ssh " + dns("box-1", "lan") + "\n"

    def topic_and_main_with_a_line(self):
        """origin has main and topic; main then gets a line the scan reports; topic merges main."""
        pub = self.bare("pub.git")
        self.git("remote", "add", "origin", pub)
        self.git("checkout", "-q", "-b", "topic")
        self.write("t.txt", "clean\n")
        base = self.commit()
        self.git("push", "-q", "--no-verify", "origin", "main", "topic")
        self.git("checkout", "-q", "main")
        self.write("m.py", "home = Path(" + dns("a", "home") + ")\n")
        published = self.commit()
        self.git("checkout", "-q", "topic")
        self.git("merge", "-q", "--no-edit", "main")
        return pub, base, published

    def push_check(self, old, url, head="HEAD"):
        sha = self.git("rev-parse", head).strip()
        args = ["--push", "origin"] + (["--push-url", url] if url else [])
        rc, out, err = self.run_scan(*args, stdin="refs/heads/topic %s refs/heads/topic %s\n" % (sha, old))
        return rc, out + err

    def test_push_after_merging_main_leaves_out_only_what_the_remote_has_now(self):
        pub, base, _ = self.topic_and_main_with_a_line()
        for old in (base, ZERO):
            self.assertEqual(self.push_check(old, pub)[0], 1, "main's line is not on the remote yet")
        self.git("push", "-q", "--no-verify", "origin", "main")
        for old in (base, ZERO):
            self.assertEqual(self.push_check(old, pub)[0], 0, "the remote has it")
            self.assertEqual(self.push_check(old, None)[0], 1, "no address: nothing is left out")
            rc, out = self.push_check(old, os.path.join(self.tmp.name, "gone.git"))
            self.assertEqual(rc, 1, "the address does not answer")
            self.assertIn("nothing is left out", out)
        self.write("t.txt", self.host_line())
        self.commit()
        self.assertEqual(self.push_check(base, pub)[0], 1, "a new commit after the merge")
        self.git("reset", "-q", "--hard", base)
        self.git("merge", "-q", "--no-commit", "--no-ff", "main")
        self.write("t.txt", self.host_line())
        self.commit()
        self.assertEqual(self.push_check(base, pub)[0], 1, "added inside the merge commit itself")

    def test_push_does_not_trust_tracking_refs(self):
        pub, base, _ = self.topic_and_main_with_a_line()
        priv = self.bare("priv.git")
        # left over: the branch was cleaned off the remote, the tracking ref is still here
        self.git("push", "-q", "--no-verify", "origin", "main:bad")
        self.git("fetch", "-q", "origin")
        subprocess.run(["git", "-C", pub, "update-ref", "-d", "refs/heads/bad"], check=True, env=self.env)
        self.assertTrue(self.git("rev-parse", "refs/remotes/origin/bad").strip())
        for old in (base, ZERO):
            self.assertEqual(self.push_check(old, pub)[0], 1, "left-over tracking ref")
        # fetched from a private address, pushed to a public one (pushurl, or a changed url)
        self.git("remote", "set-url", "origin", priv)
        self.git("push", "-q", "--no-verify", "origin", "main")
        self.git("fetch", "-q", "origin")
        self.git("remote", "set-url", "--push", "origin", pub)
        for old in (base, ZERO):
            self.assertEqual(self.push_check(old, pub)[0], 1, "only the private address has it")

    def test_push_says_fetch_when_the_remote_moved_on(self):
        pub, base, published = self.topic_and_main_with_a_line()
        self.git("push", "-q", "--no-verify", "origin", "main")
        other = os.path.join(self.tmp.name, "other")
        subprocess.run(["git", "clone", "-q", pub, other], check=True, env=self.env)
        for c in (["config", "user.email", "t@example.com"], ["config", "user.name", "t"], ["checkout", "-q", "main"],
                  ["commit", "-q", "--allow-empty", "-m", "newer"], ["push", "-q", "origin", "main"]):
            subprocess.run(["git", "-C", other, *c], check=True, env=self.env)
        rc, out = self.push_check(base, pub)
        self.assertEqual(rc, 1)
        self.assertIn("git fetch", out)
        self.git("fetch", "-q", "origin")
        self.assertEqual(self.push_check(base, pub)[0], 0)

    def test_push_new_branch_delete_and_bad_input(self):
        self.git("checkout", "-q", "-b", "topic")
        self.write("a.txt", "x " + ip(10, 9, 9, 9) + "\n")
        head = self.commit()
        rc, _, _ = self.run_scan("--push", stdin="refs/heads/topic %s refs/heads/topic %s\n" % (head, ZERO))
        self.assertEqual(rc, 1)
        rc, _, _ = self.run_scan("--push", stdin="(delete) %s refs/heads/topic %s\n" % (ZERO, head))
        self.assertEqual(rc, 0)
        for bad in ("garbage\n", "a b c\n", "refs/x nothex refs/x nothex\n"):
            self.assertEqual(self.run_scan("--push", stdin=bad)[0], 2, bad)

    def test_push_ref_name_is_scanned(self):
        head = self.git("rev-parse", "HEAD").strip()
        rc, out, _ = self.run_scan("--push", stdin="refs/heads/x %s refs/heads/testhost-alpha-fix %s\n" % (head, ZERO))
        self.assertEqual(rc, 1)
        self.assertNotIn("testhost-alpha", out)

    def test_push_annotated_tag_message_and_blob_tag(self):
        self.git("tag", "-a", "v1", "-m", "release for " + ip(10, 8, 8, 8))
        sha = self.git("rev-parse", "v1").strip()
        rc, out, _ = self.run_scan("--push", stdin="refs/tags/v1 %s refs/tags/v1 %s\n" % (sha, ZERO))
        self.assertEqual(rc, 1)
        self.assertIn("tag message", out)
        blob = self.git("rev-parse", "HEAD:README").strip()
        rc, _, _ = self.run_scan("--push", stdin="refs/tags/b %s refs/tags/b %s\n" % (blob, ZERO))
        self.assertEqual(rc, 2)

    # ---- tree, history ------------------------------------------------------
    def test_tree_and_history_first_seen(self):
        self.write("a.txt", "x " + ip(10, 9, 9, 9) + "\n")
        first = self.git("rev-parse", "--short", self.commit("leak")).strip()
        self.write("a.txt", "x " + ip(10, 9, 9, 9) + "\nmore\n")
        self.commit("touch")
        rc, out, _ = self.run_scan("--tree")
        self.assertEqual(rc, 1)
        self.assertIn("a.txt:1: private-ipv4", out)
        rc, out, _ = self.run_scan("--history")
        self.assertEqual(rc, 1)
        self.assertIn("[%s" % first[:6], out)
        self.assertEqual(out.count("a.txt:1:"), 1)

    def test_tree_scans_binary_and_large_files_and_clean_repo_passes(self):
        self.assertEqual(self.run_scan("--tree")[0], 0)
        self.write("blob.bin", b"\0" + ip(10, 0, 0, 1).encode(), mode="wb")
        self.write("big.txt", "a\n" * 600000 + ip(10, 0, 0, 2) + "\n")
        self.commit()
        rc, out, _ = self.run_scan("--tree")
        self.assertEqual(rc, 1)
        self.assertIn("blob.bin", out)
        self.assertIn("big.txt", out)

    def test_tree_fails_when_git_listing_fails(self):
        r = subprocess.run([sys.executable, SCAN, "-C", self.tmp.name, "--tree"], env=self.env,
                           stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        self.assertEqual(r.returncode, 2)

    # ---- allowlist, denylist, output ---------------------------------------
    def test_allowlist_errors_exit_2_without_echoing_the_line(self):
        self.write("tools/host-hygiene/allowlist.txt", "fixtures/*.json private-ipv4\n")
        self.commit("bad allowlist")
        rc, _, err = self.run_scan("--tree")
        self.assertEqual(rc, 2)
        self.assertNotIn("fixtures", err)

    def test_denylist_sources_fail_closed(self):
        empty = os.path.join(self.tmp.name, "empty.txt")
        with open(empty, "w") as fh:
            fh.write("# only a comment\n")
        r = subprocess.run([sys.executable, SCAN, "-C", self.repo, "--denylist-file", empty, "--tree"],
                           env=dict(self.env, HOST_DENYLIST="testhost-alpha\n"),
                           stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        self.assertEqual(r.returncode, 2)
        missing = os.path.join(self.tmp.name, "nope.txt")
        self.assertEqual(self.run_scan("--tree", env={"HOST_DENYLIST_FILE": missing}, deny=False)[0], 2)
        self.assertEqual(subprocess.run([sys.executable, SCAN, "-C", self.repo, "--denylist-file", missing, "--tree"],
                                        env=self.env, stdout=subprocess.PIPE, stderr=subprocess.PIPE).returncode, 2)

    def test_require_denylist_and_env_secret(self):
        self.write("a.txt", "host testhost-alpha\n")
        self.git("add", "-A")
        e = dict(self.env)
        run = lambda env, *extra: subprocess.run(  # noqa: E731
            [sys.executable, SCAN, "-C", self.repo, "--staged", *extra], env=env,
            stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        self.assertEqual(run(dict(e, HOST_DENYLIST="testhost-alpha\n"), "--require-denylist").returncode, 1)
        self.assertEqual(run(dict(e, HOST_DENYLIST="  \n"), "--require-denylist").returncode, 2)
        self.assertEqual(run(e, "--require-denylist").returncode, 2)
        self.assertEqual(run(dict(e, HOST_HYGIENE_REQUIRE="1")).returncode, 2)

    def test_absent_denylist_warns_and_still_runs_generic_rules(self):
        self.write("a.txt", "x " + ip(10, 9, 9, 9) + "\n")
        self.git("add", "-A")
        rc, _, err = self.run_scan("--staged", deny=False)
        self.assertEqual(rc, 1)
        self.assertIn("WARNING", err)

    def test_reveal_refused_in_ci_and_never_shows_denylist(self):
        rc, _, err = self.run_scan("--tree", "--reveal", env={"GITHUB_ACTIONS": "true"})
        self.assertEqual(rc, 2)
        self.assertIn("refused", err)
        self.write("a.txt", "x " + ip(10, 9, 9, 9) + " testhost-alpha\n")
        self.git("add", "-A")
        rc, out, _ = self.run_scan("--staged", "--reveal")
        self.assertIn(ip(10, 9, 9, 9), out)
        self.assertNotIn("testhost-alpha", out)

    def test_reveal_does_not_print_a_denylisted_address_via_another_rule(self):
        d = os.path.join(self.tmp.name, "deny-ip.txt")
        with open(d, "w") as fh:
            fh.write(ip(10, 7, 7, 7) + "\n")
        self.write("a.txt", "x " + ip(10, 7, 7, 7) + "\n")
        self.git("add", "-A")
        r = subprocess.run([sys.executable, SCAN, "-C", self.repo, "--denylist-file", d, "--staged", "--reveal"],
                           env=self.env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        self.assertEqual(r.returncode, 1)
        self.assertNotIn(ip(10, 7, 7, 7), r.stdout + r.stderr)

    def test_git_failure_message_never_echoes_input(self):
        rc, out, err = self.run_scan("--diff", "no-such-ref-testhost-alpha..HEAD")
        self.assertEqual(rc, 2)
        self.assertNotIn("testhost-alpha", out + err)

    def test_empty_file_with_private_path_name_is_caught(self):
        self.write("docs/testhost-alpha.md", "")
        self.git("add", "-A")
        rc, out, _ = self.run_scan("--staged")
        self.assertEqual(rc, 1)
        self.assertIn("path: denylist", out)
        self.git("checkout", "-q", "-b", "topic")
        self.commit("add empty file")
        rc, out, _ = self.run_scan("--diff", "main..topic")
        self.assertEqual(rc, 1)
        self.assertIn("denylist", out)

    def test_content_edit_of_an_existing_odd_path_is_not_a_path_finding(self):
        self.write("docs/" + dns("fixture", "lan") + ".txt", "one\n")
        self.commit("old")
        self.write("docs/" + dns("fixture", "lan") + ".txt", "two\n")
        self.git("add", "-A")
        rc, out, _ = self.run_scan("--staged")
        self.assertEqual((rc, out), (0, ""))

    def test_policy_is_taken_per_commit(self):
        self.git("checkout", "-q", "-b", "topic")
        self.write("fixtures/demo.json", '{"a": "%s"}\n' % ip(10, 0, 0, 1))
        self.commit("add fixture without a waiver")
        self.write("tools/host-hygiene/allowlist.txt", "fixtures/*.json private-ipv4 recorded sample\n")
        self.commit("add waiver later")
        rc, out, _ = self.run_scan("--diff", "main..topic")
        self.assertEqual(rc, 1)
        self.assertIn("fixtures/demo.json:1", out)

    def test_nested_tag_message_is_scanned(self):
        self.git("tag", "-a", "inner", "-m", "for " + dns("box", "lan"))
        inner = self.git("rev-parse", "inner").strip()
        mktag = "object %s\ntype tag\ntag outer\ntagger t <t@example.com> 0 +0000\n\nclean\n" % inner
        outer = subprocess.run(["git", "-C", self.repo, "mktag"], input=mktag, env=self.env,
                               stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, check=True).stdout.strip()
        rc, out, _ = self.run_scan("--push", stdin="refs/tags/outer %s refs/tags/outer %s\n" % (outer, ZERO))
        self.assertEqual(rc, 1)
        self.assertIn("tag message", out)

    def test_tree_reads_the_index_blob_when_the_file_is_missing_from_the_work_tree(self):
        self.write("fixtures/a.txt", "x " + ip(10, 0, 0, 1) + "\n")
        self.commit("add")
        os.remove(os.path.join(self.repo, "fixtures/a.txt"))
        rc, out, _ = self.run_scan("--tree")
        self.assertEqual(rc, 1)
        self.assertIn("fixtures/a.txt:1", out)

    def test_tree_ignores_a_clean_work_tree_overlay(self):
        self.write("fixtures/a.txt", "x " + ip(10, 0, 0, 1) + "\n")
        self.commit("add")
        self.write("fixtures/a.txt", "clean\n")
        self.assertEqual(self.run_scan("--tree")[0], 1)

    def test_merge_only_empty_path_and_control_byte_path(self):
        self.git("checkout", "-q", "-b", "side")
        self.write("docs/" + dns("fixture", "lan"), "")
        self.write("docs/\x01odd-name", "")
        self.commit("side adds empty files")
        rc, out, _ = self.run_scan("--diff", "main..side")
        self.assertEqual(rc, 1)
        self.assertIn("local-hostname", out)

    def test_tag_named_like_a_short_sha_cannot_select_a_policy(self):
        self.git("checkout", "-q", "-b", "topic")
        self.write("fixtures/demo.json", '{"a": "%s"}\n' % ip(10, 0, 0, 1))
        first = self.commit("add")
        self.git("tag", first[:7], "HEAD", check=False)
        self.write("tools/host-hygiene/allowlist.txt", "fixtures/*.json private-ipv4 recorded sample\n")
        self.commit("waiver later")
        self.git("tag", "-f", first[:7], "HEAD", check=False)
        rc, _, _ = self.run_scan("--diff", "main..topic")
        self.assertEqual(rc, 1)

    def test_denylist_match_masks_other_rules_case_insensitively(self):
        d = os.path.join(self.tmp.name, "d.txt")
        with open(d, "w") as fh:
            fh.write("Fd42\n")
        self.write("a.txt", "x " + ":".join(["fd42", "", "1234"]) + "\n")
        self.git("add", "-A")
        r = subprocess.run([sys.executable, SCAN, "-C", self.repo, "--denylist-file", d, "--staged"],
                           env=self.env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        self.assertEqual(r.returncode, 1)
        self.assertNotIn("fd42", r.stdout.lower())

    def test_denylist_strict_decoding_and_grammar(self):
        d = os.path.join(self.tmp.name, "bad.bin")
        with open(d, "wb") as fh:
            fh.write(b"fixture-\xff\n")
        self.assertEqual(self.run_scan("--tree", "--denylist-file", d, deny=False)[0], 2)
        with open(d, "wb") as fh:
            fh.write("caf\u00e9-host\n".encode())
        self.assertEqual(self.run_scan("--tree", "--denylist-file", d, deny=False)[0], 2)

    def test_hostname_before_brackets_and_apostrophe_before_html_marker(self):
        self.assertEqual(rules("Connect to " + dns("fixture", "lan") + "[1]"), ["local-hostname"])
        a = ip(10, 0, 0, 1)
        self.assertEqual(rules("Don't " + a + " <!-- @@ allow private-ipv4 -- doc example -->"), [])

    def test_stream_close_kills_children_holding_the_pipe(self):
        import time
        fake = os.path.join(self.tmp.name, "fakegit2")
        with open(fake, "w") as fh:
            fh.write("#!/bin/sh\nsleep 6 &\necho first\n")
        os.chmod(fake, 0o755)
        g = scan.Git(self.repo)
        g._cmd = lambda args: [fake]
        t0 = time.time()
        it = g.stream(["x"])
        next(it)
        it.close()
        self.assertLess(time.time() - t0, 3)

    def test_control_characters_in_paths_are_escaped(self):
        s = scanner()
        rep_ = scan.Report(False, s)
        rep_.add("a\nb.txt:1", "private-ipv4", ip(10, 0, 0, 1))
        self.assertNotIn("\n", rep_.items[0][0])
        self.assertIn("\\x0a", rep_.items[0][0])

    def test_denylist_entries_are_validated(self):
        for body in ("two words\n", "qx\n"):
            d = os.path.join(self.tmp.name, "bad.txt")
            with open(d, "w") as fh:
                fh.write(body)
            self.assertEqual(self.run_scan("--tree", "--denylist-file", d, deny=False)[0], 2, body)

    def test_bounded_run_kills_the_whole_process_group(self):
        import time
        fake = os.path.join(self.tmp.name, "fakegit")
        with open(fake, "w") as fh:
            fh.write("#!/bin/sh\nsleep 5 &\necho hi\nsleep 5\n")
        os.chmod(fake, 0o755)
        t0 = time.time()
        with self.assertRaises(SystemExit):
            scan.run_bounded([fake], 0.3)
        self.assertLess(time.time() - t0, 3)

    # ---- hook installer -----------------------------------------------------
    def install(self):
        os.makedirs(os.path.join(self.repo, "tools/host-hygiene"), exist_ok=True)
        for name in ("scan.py", "install-hook.sh"):
            with open(os.path.join(HERE, name)) as src, \
                    open(os.path.join(self.repo, "tools/host-hygiene", name), "w") as dst:
                dst.write(src.read())
        subprocess.run(["sh", os.path.join(self.repo, "tools/host-hygiene/install-hook.sh")],
                       check=True, env=self.env, cwd=self.repo, stdout=subprocess.PIPE, stderr=subprocess.PIPE)

    def read_hook(self, name):
        with open(os.path.join(self.repo, ".git/hooks", name)) as fh:
            return fh.read()

    def test_hook_installer_idempotent_blocks_and_survives_exit_0(self):
        hook = os.path.join(self.repo, ".git/hooks/pre-commit")
        with open(hook, "w") as fh:
            fh.write("#!/bin/sh\necho existing-hook-ran\nexit 0\n")
        os.chmod(hook, 0o755)
        self.install()
        self.install()
        for name in ("pre-commit", "pre-push"):
            self.assertEqual(self.read_hook(name).count(">>> host-hygiene >>>"), 1, name)
        self.assertIn("existing-hook-ran", self.read_hook("pre-commit"))
        self.assertTrue(self.read_hook("pre-commit").startswith("#!/bin/sh\n# >>>"))
        self.env["HOST_DENYLIST_FILE"] = self.deny
        self.write("a.txt", "x " + ip(10, 9, 9, 9) + "\n")
        self.git("add", "a.txt")
        r = subprocess.run(["git", "-C", self.repo, "commit", "-m", "bad"], env=self.env,
                           stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        self.assertNotEqual(r.returncode, 0)
        self.assertIn("private-ipv4", r.stdout + r.stderr)

    def test_installed_hook_blocks_a_real_push_with_a_left_over_ref_and_lets_a_merged_main_through(self):
        pub, _, _ = self.topic_and_main_with_a_line()
        self.install()
        self.env["HOST_DENYLIST_FILE"] = self.deny

        def push():
            return subprocess.run(["git", "-C", self.repo, "push", "origin", "topic"], env=self.env,
                                  stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)

        self.git("push", "-q", "--no-verify", "origin", "main:bad")
        subprocess.run(["git", "-C", pub, "update-ref", "-d", "refs/heads/bad"], check=True, env=self.env)
        r = push()
        self.assertNotEqual(r.returncode, 0)
        self.assertIn("local-hostname", r.stdout + r.stderr)
        self.git("push", "-q", "--no-verify", "origin", "main")
        r = push()
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)

    def test_hook_fails_when_scanner_copy_is_missing(self):
        self.install()
        os.remove(os.path.join(self.repo, ".git/hooks/host-hygiene/scan.py"))
        self.write("a.txt", "fine\n")
        self.git("add", "a.txt")
        r = subprocess.run(["git", "-C", self.repo, "commit", "-m", "x"], env=self.env,
                           stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        self.assertNotEqual(r.returncode, 0)
        self.assertIn("scanner missing", r.stderr)

    def test_hook_installer_rejects_non_posix_interpreters_and_keeps_shebangless_hooks(self):
        hook = os.path.join(self.repo, ".git/hooks/pre-commit")
        with open(hook, "w") as fh:
            fh.write("#!/usr/bin/env fish\necho hi\n")
        os.makedirs(os.path.join(self.repo, "tools/host-hygiene"), exist_ok=True)
        for name in ("scan.py", "install-hook.sh"):
            with open(os.path.join(HERE, name)) as src, \
                    open(os.path.join(self.repo, "tools/host-hygiene", name), "w") as dst:
                dst.write(src.read())
        r = subprocess.run(["sh", os.path.join(self.repo, "tools/host-hygiene/install-hook.sh")],
                           env=self.env, cwd=self.repo, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        self.assertNotEqual(r.returncode, 0)
        with open(hook) as fh:
            self.assertEqual(fh.read(), "#!/usr/bin/env fish\necho hi\n")
        os.remove(hook)
        with open(hook, "w") as fh:
            fh.write("echo no-shebang-hook-ran\n")
        self.install()
        self.assertIn("no-shebang-hook-ran", self.read_hook("pre-commit"))

    def test_hook_installer_rejects_shell_options_that_could_skip_the_guard(self):
        hook = os.path.join(self.repo, ".git/hooks/pre-commit")
        with open(hook, "w") as fh:
            fh.write("#!/bin/sh -n\necho hi\n")
        os.makedirs(os.path.join(self.repo, "tools/host-hygiene"), exist_ok=True)
        for name in ("scan.py", "install-hook.sh"):
            with open(os.path.join(HERE, name)) as src, \
                    open(os.path.join(self.repo, "tools/host-hygiene", name), "w") as dst:
                dst.write(src.read())
        r = subprocess.run(["sh", os.path.join(self.repo, "tools/host-hygiene/install-hook.sh")],
                           env=self.env, cwd=self.repo, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        self.assertNotEqual(r.returncode, 0)
        with open(hook, "w") as fh:
            fh.write("#!/bin/sh -e\necho hi\n")
        self.install()

    def test_pre_push_hook_replays_stdin_to_the_rest_of_the_hook(self):
        hook = os.path.join(self.repo, ".git/hooks/pre-push")
        with open(hook, "w") as fh:
            fh.write("#!/bin/sh\ncat > %s\nexit 0\n" % os.path.join(self.tmp.name, "seen.txt"))
        os.chmod(hook, 0o755)
        self.install()
        self.env["HOST_DENYLIST_FILE"] = self.deny
        head = self.git("rev-parse", "HEAD").strip()
        r = subprocess.run(["sh", hook, "origin", "url"], input="refs/heads/m %s refs/heads/m %s\n" % (head, head),
                           cwd=self.repo, env=self.env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        self.assertEqual(r.returncode, 0, r.stderr)
        with open(os.path.join(self.tmp.name, "seen.txt")) as fh:
            self.assertIn(head, fh.read())


class SelfScanTests(unittest.TestCase):
    def test_tool_files_are_clean(self):
        s = scanner()
        for name in os.listdir(HERE):
            if name.endswith((".py", ".sh", ".md", ".txt")):
                with open(os.path.join(HERE, name), encoding="utf-8") as fh:
                    pm = None
                    for i, line in enumerate(fh, 1):
                        found, pm = s.scan_line(name, line.rstrip("\n"), pm)
                        self.assertEqual(found, [], "%s:%d" % (name, i))


if __name__ == "__main__":
    unittest.main(verbosity=1)

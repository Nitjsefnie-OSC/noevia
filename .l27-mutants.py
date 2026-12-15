import subprocess, shutil, re, sys
CR = "crates/borrowed-intelligence/src/"
M = [
 ("F1 persist is a no-op", CR+"ledger.rs",
  "Some(sink) => sink.store(&st.snapshot()).map_err(|_| LedgerError::Persist),", "Some(_) => Ok(()),"),
 ("F2a no send gate", CR+"boundary.rs",
  "let _gate = self.ledger.send_gate();", ""),
 ("F2b consume skips revocation", CR+"ledger.rs",
  "st.prune(now);\n        if st.revocations.iter().any(|r| r.covers(g)) {", "st.prune(now);\n        if false && st.revocations.iter().any(|r| r.covers(g)) {"),
 ("F3 endpoint id not bound", CR+"boundary.rs",
  '("endpoint", grant.endpoint == e.id),', '("endpoint", true),'),
 ("F4a no normalisation", CR+"packet.rs",
  "pub fn normalize(text: &str) -> String {", "pub fn normalize(text: &str) -> String {\n    #[allow(clippy::needless_return)]\n    return text.to_owned();\n    #[allow(unreachable_code)]\n    {"),
 ("F4b no joined scan", CR+"packet.rs",
  "let joined: String = self.items.iter().map(|i| i.text.as_str()).collect();", "let joined = String::new();"),
 ("F4c over-cap denied text skipped silently", CR+"packet.rs",
  "self.overflow = true;", "self.overflow = false;"),
 ("F5 unknown source allowed", CR+"packet.rs",
  "let rule = if it.origin.source == Source::Unknown {", "let rule = if false {"),
 ("F6 no card detection", CR+"packet.rs",
  "fn card_numbers(text: &str) -> Vec<String> {", "fn card_numbers(text: &str) -> Vec<String> {\n    if !text.is_empty() {\n        return Vec::new();\n    }"),
 ("F7 token in Debug", CR+"boundary.rs",
  '.field("token", &"<redacted>")', '.field("token", &self.token)'),
 ("F8 nonce revoke uses iat", CR+"ledger.rs",
  "Scope::Nonce(n) => return *n == g.nonce,", "Scope::Nonce(n) => return *n == g.nonce && g.iat <= self.at,"),
 ("N12 window grant reusable in a run", CR+"boundary.rs",
  "if !used.insert(p.grant.nonce.clone()) {", "if false {"),
]
for name, path, old, new in M:
    src = open(path).read()
    if old not in src:
        print(f"MUTANT {name}: PATTERN NOT FOUND"); continue
    shutil.copy(path, path + ".orig")
    s = src.replace(old, new, 1)
    if name.startswith("F4a"):
        # close the extra brace opened above, at the end of the function: append a closing brace after the original body
        i = s.index("{", s.index("#[allow(unreachable_code)]")) + 1
        # find the end of the original function body
        depth, j = 1, i
        while depth:
            c = s[j]; depth += (c == "{") - (c == "}"); j += 1
        s = s[:j-1] + "}\n}" + s[j:]  # original closing brace -> inner close + function close
    open(path, "w").write(s)
    r = subprocess.run("cargo test --locked --no-fail-fast -p borrowed-intelligence 2>&1", shell=True, capture_output=True, text=True)
    out = r.stdout
    failed = sorted(set(re.findall(r"^test (\S+) \.\.\. FAILED", out, re.M)))
    err = "COMPILE-ERROR" if re.search(r"^error(\[|:)", out, re.M) and not failed else ""
    print(f"MUTANT {name}: {len(failed)} failing: {', '.join(failed) or '-'} {err}")
    shutil.move(path + ".orig", path)
print("MUTANTS-DONE")

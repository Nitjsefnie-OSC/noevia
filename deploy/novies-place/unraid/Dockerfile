# Push-only receiver for Novie's Place, for servers whose own SSH daemon must not be changed
# (Unraid). Build context is deploy/novies-place. See ../INSTALL.md section 3.
FROM debian:bookworm-slim@sha256:8fc23199a66929a35c183c2592c022cd5a99f07fd512fc0e1b9cee4b7329fe2c
# The package's own host keys are removed: each install generates one into its mounted volume.
RUN apt-get update \
 && apt-get install -y --no-install-recommends openssh-server python3 \
 && rm -rf /var/lib/apt/lists/* /etc/ssh/ssh_host_* \
 && groupadd --gid 10001 snapshot \
 && useradd --uid 10002 --gid 10001 --no-create-home --home-dir /nonexistent --shell /bin/sh tideline-push \
 && usermod --password '*' tideline-push
COPY --chmod=0755 tideline-ingest /usr/local/bin/tideline-ingest
COPY --chmod=0644 unraid/sshd_config /etc/ssh/sshd_config
# Fail the build, not the server, on a config sshd rejects.
RUN ssh-keygen -q -t ed25519 -N '' -f /tmp/check \
 && mkdir -p /run/sshd \
 && /usr/sbin/sshd -t -f /etc/ssh/sshd_config -h /tmp/check \
 && rm -rf /tmp/check /tmp/check.pub /run/sshd
EXPOSE 2222
# /run is a fresh tmpfs and the host key volume starts empty, so both are prepared at start.
CMD ["/bin/sh", "-euc", "mkdir -p -m 0755 /run/sshd; k=/etc/tideline/hostkeys/ssh_host_ed25519_key; [ -f \"$k\" ] || ssh-keygen -q -t ed25519 -N '' -f \"$k\"; exec /usr/sbin/sshd -D -e -f /etc/ssh/sshd_config"]

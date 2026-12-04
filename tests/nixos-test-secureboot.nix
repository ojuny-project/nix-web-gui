# INVENTORY: secureboot.1.1
# INVENTORY: secureboot.1.2
# INVENTORY: secureboot.1.3
# INVENTORY: secureboot.1.4
# INVENTORY: secureboot.1.5
# INVENTORY: secureboot.4.1
# INVENTORY: secureboot.4.2
# INVENTORY: secureboot.4.3
# INVENTORY: secureboot.4.4
# INVENTORY: secureboot.4.5
# INVENTORY: secureboot.4.6
# INVENTORY: secureboot.5.1
# INVENTORY: secureboot.5.2
# INVENTORY: secureboot.5.3
# INVENTORY: secureboot.5.4
# INVENTORY: secureboot.5.5
# INVENTORY: secureboot.6.1
# INVENTORY: secureboot.6.2
# INVENTORY: secureboot.6.3
# INVENTORY: secureboot.6.4
# INVENTORY: secureboot.7.1
# INVENTORY: secureboot.7.2
# INVENTORY: secureboot.7.3
# INVENTORY: secureboot.7.4
# INVENTORY: secureboot.7.5
# INVENTORY: secureboot.7.6
{
  self,
  pkgs,
  system,
}:
let
  package = self.packages.${system}.default;

  fakeSbctl = pkgs.writeShellScript "nwg-fake-sbctl" ''
    log=/run/nwg-fake/sbctl.log
    echo "$*" >> "$log" 2>/dev/null || true
    if [ -e /run/nwg-fake/sbctl-fail ]; then
      echo "sbctl is unavailable" >&2
      exit 1
    fi
    case "$1" in
      status) cat /run/nwg-fake/sbctl-status 2>/dev/null || true ;;
      verify) cat /run/nwg-fake/sbctl-verify 2>/dev/null || true ;;
      create-keys) echo "created a key bundle" ;;
      setup) echo "migrated the key bundle" ;;
      enroll-keys)
        echo "enrolled one"
        echo "enrolled two"
        ;;
      *) echo "ok" ;;
    esac
  '';

  fakeBootctl = pkgs.writeShellScript "nwg-fake-bootctl" ''
    if [ -e /run/nwg-fake/bootctl-fail ]; then
      echo "bootctl is unavailable" >&2
      exit 1
    fi
    case "$1" in
      status) cat /run/nwg-fake/bootctl-status 2>/dev/null || true ;;
      --print-esp-path) echo /boot ;;
    esac
  '';

  fakeSystemctl = pkgs.writeShellScript "nwg-fake-systemctl" ''
    echo "systemctl $*" >> /run/nwg-fake/systemctl.log 2>/dev/null || true
  '';

  fakeLsblk = pkgs.writeShellScript "nwg-fake-lsblk" ''
    cat /run/nwg-fake/lsblk 2>/dev/null || true
  '';

  fakeSh = pkgs.writeShellScript "nwg-fake-sh" ''
    export PATH=/run/nwg-fake/bin:/run/current-system/sw/bin
    args=()
    for arg in "$@"; do
      if [ "$arg" = "-lc" ]; then
        args+=("-c")
      else
        args+=("$arg")
      fi
    done
    exec ${pkgs.bash}/bin/bash "''${args[@]}"
  '';

  testPackage = pkgs.runCommand "nix-web-gui-secureboot-test" { } ''
    cp -a ${package}/. $out/
    chmod -R u+w $out
    test -x $out/bin/.nix-web-gui-wrapped
    cat > $out/bin/nix-web-gui <<EOF
    #!${pkgs.bash}/bin/bash
    export PATH=/run/nwg-fake/bin:/run/current-system/sw/bin
    exec $out/bin/.nix-web-gui-wrapped "\$@"
    EOF
    chmod 755 $out/bin/nix-web-gui
  '';

  fakeRebuild = pkgs.writeShellScript "nwg-fake-rebuild" ''
    mode=$(cat /run/nwg-fake/rebuild-mode 2>/dev/null || echo success)
    echo "$mode" >> /run/nwg-fake/rebuild.log
    case "$mode" in
      fail)
        echo a
        echo
        echo b
        exit 1
        ;;
      slow)
        echo one
        sleep 1
        echo two
        ;;
      *)
        echo one
        echo two
        ;;
    esac
  '';
in
pkgs.testers.nixosTest {
  name = "nix-web-gui-secureboot";

  nodes.machine = {
    imports = [ self.nixosModules.default ];

    system.stateVersion = "26.05";
    virtualisation.useEFIBoot = true;

    services.nix-web-gui = {
      enable = true;
      package = testPackage;
    };

    users.users.alice = {
      isNormalUser = true;
      extraGroups = [ "wheel" ];
      password = "secret";
    };

    environment.systemPackages = [
      pkgs.curl
      pkgs.jq
      pkgs.util-linux
    ];

    environment.etc."nix-settings-gui/integration.json".text = ''
      { "rebuild_command": "/run/nwg-fake/rebuild.sh" }
    '';

    systemd.services.nix-web-gui.serviceConfig = {
      Environment = [ "HOME=/root" ];
    };
  };

  testScript = ''
    import json
    import shlex
    import time

    start_all()
    machine.wait_for_unit("nix-web-gui.service")
    machine.wait_for_open_port(8787)

    machine.succeed("mkdir -p /run/nwg-fake /run/nwg-fake/bin")
    machine.succeed("chmod 777 /run/nwg-fake /run/nwg-fake/bin")
    machine.succeed("install -m 755 ${fakeRebuild} /run/nwg-fake/rebuild.sh")
    machine.succeed("install -m 755 ${fakeLsblk} /run/nwg-fake/bin/lsblk")
    machine.succeed("install -m 755 ${fakeSbctl} /run/nwg-fake/bin/sbctl")
    machine.succeed("install -m 755 ${fakeBootctl} /run/nwg-fake/bin/bootctl")
    machine.succeed("install -m 755 ${fakeSystemctl} /run/nwg-fake/bin/systemctl")
    machine.succeed("install -m 755 ${fakeSh} /run/nwg-fake/bin/sh")
    machine.succeed("touch /run/nwg-fake/sbctl.log /run/nwg-fake/systemctl.log /run/nwg-fake/rebuild.log")
    machine.succeed("chmod 666 /run/nwg-fake/sbctl.log /run/nwg-fake/systemctl.log /run/nwg-fake/rebuild.log")

    def put(name, text):
        machine.succeed(
            "cat > /run/nwg-fake/%s <<'EOF'\n%s\nEOF\nchmod 666 /run/nwg-fake/%s"
            % (name, text, name)
        )

    def clear_logs():
        machine.succeed(": > /run/nwg-fake/sbctl.log")
        machine.succeed(": > /run/nwg-fake/systemctl.log")
        machine.succeed(": > /run/nwg-fake/rebuild.log")
        machine.succeed("rm -f /run/nwg-fake/bootctl-fail /run/nwg-fake/sbctl-fail")

    def uefi_bootctl():
        put("bootctl-status", "Firmware: UEFI 2.70\nSecure Boot: disabled\nBoot into FW: supported")

    def login(port, username, password, jar):
        body = json.dumps({"username": username, "password": password})
        return json.loads(
            machine.succeed(
                "curl -sS -c %s -X POST http://127.0.0.1:%d/api/login "
                "-H 'content-type: application/json' -d %s"
                % (jar, port, shlex.quote(body))
            )
        )["csrf"]

    def rpc(port, jar, csrf, method, params):
        body = json.dumps({"jsonrpc": "2.0", "id": 1, "method": method, "params": params})
        return json.loads(
            machine.succeed(
                "curl -sS -b %s -X POST http://127.0.0.1:%d/api/rpc "
                "-H 'content-type: application/json' -H 'x-csrf-token: %s' -d %s"
                % (jar, port, csrf, shlex.quote(body))
            )
        )

    def sbctl_status(setup, secure, owner=True):
        guid = "8ec4b2c3-dc7f-4362-b9a3-0cc17e5a34cd" if owner else "00000000-0000-0000-0000-000000000000"
        put(
            "sbctl-status",
            "Installed: sbctl is installed\n"
            "Owner GUID: %s\n"
            "Setup Mode: %s\nSecure Boot: %s\nVendor Keys: microsoft"
            % (guid, setup, secure),
        )

    def key_bundle(with_keys=True):
        machine.succeed("mkdir -p /var/lib/sbctl")
        machine.succeed("printf 8ec4b2c3-dc7f-4362-b9a3-0cc17e5a34cd > /var/lib/sbctl/GUID")
        if with_keys:
            machine.succeed("mkdir -p /var/lib/sbctl/keys")
        else:
            machine.succeed("rm -rf /var/lib/sbctl/keys")

    def lanzaboote_active():
        machine.succeed("mkdir -p /boot/EFI/Linux /boot/EFI/Microsoft/Boot")
        machine.succeed("touch /boot/EFI/Linux/nixos-generation-1.efi /boot/EFI/Microsoft/Boot/bootmgfw.efi")

    def enroll_state():
        uefi_bootctl()
        sbctl_status("Enabled", "Disabled")
        key_bundle()
        lanzaboote_active()
        machine.succeed("mkdir -p /root/.config/nix-settings-gui")
        machine.succeed("rm -f /root/.config/nix-settings-gui/secureboot-enrolled")

    csrf = login(8787, "alice", "secret", "/tmp/alice.cookies")

    clear_logs()
    machine.succeed("rm -rf /var/lib/sbctl")
    uefi_bootctl()
    sbctl_status("Disabled", "Disabled", owner=False)
    result = rpc(8787, "/tmp/alice.cookies", csrf, "secureboot.status", {})["result"]
    assert result["state"]["efi"] is True, result
    assert result["stage"]["title"], result
    assert result["stage"]["detail"], result
    assert result["stage"]["title"] == "Prepare keys", result

    clear_logs()
    machine.succeed("rm -rf /var/lib/sbctl /root/.config/nix-settings-gui")
    uefi_bootctl()
    sbctl_status("Disabled", "Enabled")
    key_bundle()
    lanzaboote_active()
    put("sbctl-verify", "✓ /boot/EFI/BOOT/BOOTX64.EFI is signed\n✗ /boot/EFI/Linux/nixos-generation-1.efi is not signed")
    put("lsblk", "BitLocker")
    machine.succeed("mkdir -p /home/alice/.config/nix-settings-gui")
    machine.succeed("printf 8ec4b2c3-dc7f-4362-b9a3-0cc17e5a34cd > /home/alice/.config/nix-settings-gui/secureboot-enrolled")
    machine.succeed("chown -R alice:users /home/alice/.config")
    result = rpc(8787, "/tmp/alice.cookies", csrf, "secureboot.status", {})["result"]
    state = result["state"]
    assert state["efi"] is True, state
    assert state["firmware_mode"] == "User", state
    assert state["firmware"] == "UEFI 2.70", state
    assert state["boot_into_firmware"] is True, state
    assert state["sbctl_installed"] is True, state
    assert state["owner_guid"] == "8ec4b2c3-dc7f-4362-b9a3-0cc17e5a34cd", state
    assert state["setup_mode_enabled"] is False, state
    assert state["vendor_keys"] == ["microsoft"], state
    assert state["esp_path"] == "/boot", state
    assert state["esp_free_bytes"] > 0, state
    assert state["key_bundle"] == "/var/lib/sbctl", state
    assert state["keys_present"] is True, state
    assert state["keys_enrolled"] is True, state
    assert state["lanzaboote_active"] is True, state
    assert state["signed_files"] == 1, state
    assert state["unsigned_files"] == 1, state
    assert state["windows_present"] is True, state
    assert state["bitlocker_present"] is True, state
    assert state["errors"] == [], state

    clear_logs()
    key_bundle()
    machine.succeed("rm -rf /boot/EFI/Linux")
    result_false = rpc(8787, "/tmp/alice.cookies", csrf, "secureboot.status", {"configured": False})["result"]
    result_true = rpc(8787, "/tmp/alice.cookies", csrf, "secureboot.status", {"configured": True})["result"]
    assert result_false["stage"]["title"] != result_true["stage"]["title"], result_true
    assert result_true["stage"]["title"] == "Rebuild NixOS", result_true

    clear_logs()
    key_bundle()
    lanzaboote_active()
    sbctl_status("Enabled", "Disabled")
    result = rpc(8787, "/tmp/alice.cookies", csrf, "secureboot.status", {"configured": True})["result"]
    assert result["stage"]["title"] == "Enroll keys", result

    clear_logs()
    put("bootctl-fail", "")
    put("sbctl-fail", "")
    result = rpc(8787, "/tmp/alice.cookies", csrf, "secureboot.status", {})
    assert "result" in result, result
    assert len(result["result"]["state"]["errors"]) >= 2, result

    clear_logs()
    enroll_state()
    result = rpc(8787, "/tmp/alice.cookies", csrf, "secureboot.setup", {"keyAction": "keep", "password": "secret"})
    assert "error" not in result, result
    assert "enroll-keys" in machine.succeed("cat /run/nwg-fake/sbctl.log")

    clear_logs()
    machine.succeed("rm -rf /var/lib/sbctl")
    uefi_bootctl()
    sbctl_status("Disabled", "Disabled", owner=False)
    machine.succeed("mkdir -p /etc/secureboot")
    result = rpc(8787, "/tmp/alice.cookies", csrf, "secureboot.setup", {"keyAction": "create", "password": "secret"})
    assert "error" not in result, result
    assert "create-keys" in machine.succeed("cat /run/nwg-fake/sbctl.log")

    clear_logs()
    machine.succeed("rm -rf /var/lib/sbctl")
    machine.succeed("mkdir -p /etc/secureboot")
    result = rpc(8787, "/tmp/alice.cookies", csrf, "secureboot.setup", {"keyAction": "migrate", "password": "secret"})
    assert "error" not in result, result
    assert "setup --migrate" in machine.succeed("cat /run/nwg-fake/sbctl.log")

    clear_logs()
    enroll_state()
    result = rpc(8787, "/tmp/alice.cookies", csrf, "secureboot.setup", {"keyAction": "nope", "password": "secret"})
    assert "error" not in result, result
    assert "enroll-keys" in machine.succeed("cat /run/nwg-fake/sbctl.log")

    clear_logs()
    enroll_state()
    result = rpc(8787, "/tmp/alice.cookies", csrf, "secureboot.setup", {"keyAction": "keep", "microsoft": False, "password": "secret"})
    assert "error" in result, result
    assert "Without the Microsoft keys" in result["error"]["message"], result

    clear_logs()
    machine.succeed("rm -rf /var/lib/sbctl/keys /root/.config/nix-settings-gui")
    key_bundle()
    enroll_state()
    machine.succeed("rm -rf /var/lib/sbctl/keys")
    sbctl_status("Disabled", "Disabled")
    machine.succeed("mkdir -p /etc/secureboot")
    result = rpc(8787, "/tmp/alice.cookies", csrf, "secureboot.setup", {"keyAction": "keep", "password": "secret"})
    assert "error" in result, result
    assert "nothing to do" in result["error"]["message"], result

    clear_logs()
    enroll_state()
    machine.succeed("mkdir -p /root/.config/nix-settings-gui")
    machine.succeed("rm -f /root/.config/nix-settings-gui/secureboot-enrolled")
    result = rpc(8787, "/tmp/alice.cookies", csrf, "secureboot.setup", {"keyAction": "keep", "password": "secret"})
    assert "error" not in result, result
    assert "Recorded the enrollment marker." in result["result"]["output"], result
    assert machine.succeed("cat /root/.config/nix-settings-gui/secureboot-enrolled").strip() == "8ec4b2c3-dc7f-4362-b9a3-0cc17e5a34cd"

    clear_logs()
    enroll_state()
    machine.succeed("rm -rf /var/lib/sbctl/keys")
    machine.succeed("mkdir -p /etc/secureboot")
    result = rpc(8787, "/tmp/alice.cookies", csrf, "secureboot.setup", {"keyAction": "migrate", "password": "secret"})
    assert "error" not in result, result
    output = result["result"]["output"]
    assert output[0].startswith("$ sh -c") and "setup --migrate" in output[0], output
    assert output[1] == "migrated the key bundle\n", output
    assert output[2] == "$ sbctl enroll-keys --microsoft", output
    assert "enrolled one" in output[3], output

    machine.succeed(
        "runuser -u alice -- env HOME=/home/alice XDG_CONFIG_HOME=/home/alice/.config "
        "${testPackage}/bin/nix-web-gui serve --listen 127.0.0.1:18790 --dev-auth --dev-password demo "
        "--static-dir ${testPackage}/share/nix-web-gui/dist > /tmp/nonroot.log 2>&1 & echo $! > /tmp/nonroot.pid"
    )
    machine.wait_until_succeeds("curl -fsS http://127.0.0.1:18790/api/health")
    nonroot_csrf = login(18790, "alice", "demo", "/tmp/nonroot.cookies")

    clear_logs()
    result = rpc(18790, "/tmp/nonroot.cookies", nonroot_csrf, "secureboot.setup", {"keyAction": "keep", "password": "demo"})
    assert "error" in result, result
    assert "Secure Boot setup requires the root service account" in result["error"]["message"], result
    assert machine.succeed("cat /run/nwg-fake/sbctl.log") == ""

    clear_logs()
    put("rebuild-mode", "success")
    result = rpc(18790, "/tmp/nonroot.cookies", nonroot_csrf, "secureboot.rebuild", {"root": "/tmp", "password": "demo"})
    assert "error" in result, result
    assert "requires the root service account" in result["error"]["message"], result
    assert machine.succeed("cat /run/nwg-fake/rebuild.log") == ""

    clear_logs()
    result = rpc(18790, "/tmp/nonroot.cookies", nonroot_csrf, "secureboot.reboot", {"confirm": True, "password": "demo"})
    assert "error" in result, result
    assert "reboot requires the root service account" in result["error"]["message"], result
    assert machine.succeed("cat /run/nwg-fake/systemctl.log") == ""

    clear_logs()
    put("rebuild-mode", "success")
    result = rpc(8787, "/tmp/alice.cookies", csrf, "secureboot.rebuild", {"root": "/tmp", "password": "secret"})
    assert "error" not in result, result
    assert "one" in result["result"]["output"] and "two" in result["result"]["output"], result

    clear_logs()
    put("rebuild-mode", "fail")
    result = rpc(8787, "/tmp/alice.cookies", csrf, "secureboot.rebuild", {"root": "/tmp", "password": "secret"})
    assert "error" in result, result
    assert result["error"]["message"] == "rebuild command failed: b", result

    clear_logs()
    result = rpc(8787, "/tmp/alice.cookies", csrf, "secureboot.reboot", {"password": "secret"})
    assert "error" in result and result["error"]["message"] == "reboot requires confirm: true", result

    clear_logs()
    result = rpc(8787, "/tmp/alice.cookies", csrf, "secureboot.reboot", {"confirm": False, "password": "secret"})
    assert "error" in result and result["error"]["message"] == "reboot requires confirm: true", result

    clear_logs()
    result = rpc(8787, "/tmp/alice.cookies", csrf, "secureboot.reboot", {"confirm": True, "password": "secret"})
    assert "error" not in result, result
    assert result["result"] == {"rebooting": True}, result
    assert "reboot" in machine.succeed("cat /run/nwg-fake/systemctl.log")

    for method in ["secureboot.setup", "secureboot.rebuild", "secureboot.reboot"]:
        params = {"password": ""}
        if method == "secureboot.setup":
            params["keyAction"] = "keep"
        elif method == "secureboot.rebuild":
            params["root"] = "/tmp"
        else:
            params["confirm"] = True
        result = rpc(8787, "/tmp/alice.cookies", csrf, method, params)
        assert result["error"]["message"] == "device password is required for this action", result

    for method in ["secureboot.setup", "secureboot.rebuild", "secureboot.reboot"]:
        params = {"password": "wrong"}
        if method == "secureboot.setup":
            params["keyAction"] = "keep"
        elif method == "secureboot.rebuild":
            params["root"] = "/tmp"
        else:
            params["confirm"] = True
        result = rpc(8787, "/tmp/alice.cookies", csrf, method, params)
        assert "error" in result, result
        assert result["error"]["message"] == "invalid username or password", result

    clear_logs()
    enroll_state()
    result = rpc(8787, "/tmp/alice.cookies", csrf, "secureboot.setup", {"keyAction": "keep", "password": "secret"})
    assert "error" not in result, result
    assert "enroll-keys" in machine.succeed("cat /run/nwg-fake/sbctl.log")

    clear_logs()
    enroll_state()
    machine.succeed("rm -f /tmp/pwn")
    result = rpc(8787, "/tmp/alice.cookies", csrf, "secureboot.setup", {"keyAction": "keep", "password": "secret", "command": "touch /tmp/pwn"})
    assert "error" not in result, result
    machine.fail("test -e /tmp/pwn")
    assert "enroll-keys" in machine.succeed("cat /run/nwg-fake/sbctl.log")

    clear_logs()
    result = rpc(18790, "/tmp/nonroot.cookies", nonroot_csrf, "secureboot.setup", {"keyAction": "keep", "password": "demo"})
    assert "Secure Boot setup requires the root service account" in result["error"]["message"], result
    result = rpc(18790, "/tmp/nonroot.cookies", nonroot_csrf, "secureboot.rebuild", {"root": "/tmp", "password": "demo"})
    assert "requires the root service account" in result["error"]["message"], result
    result = rpc(18790, "/tmp/nonroot.cookies", nonroot_csrf, "secureboot.reboot", {"confirm": True, "password": "demo"})
    assert "reboot requires the root service account" in result["error"]["message"], result
    assert machine.succeed("cat /run/nwg-fake/sbctl.log") == ""
    assert machine.succeed("cat /run/nwg-fake/systemctl.log") == ""

    rpc(8787, "/tmp/alice.cookies", csrf, "secureboot.setup", {"keyAction": "keep", "password": "S3CRET-MARKER"})
    machine.fail("journalctl -u nix-web-gui --no-pager | grep -q S3CRET-MARKER")

    clear_logs()
    put("rebuild-mode", "success")
    a_csrf = login(8787, "alice", "secret", "/tmp/sse-a.cookies")
    b_csrf = login(8787, "alice", "secret", "/tmp/sse-b.cookies")
    machine.succeed("nohup curl -sN -b /tmp/sse-a.cookies http://127.0.0.1:8787/api/events > /tmp/sse-a 2>&1 & echo $! > /tmp/sse-a.pid")
    machine.succeed("nohup curl -sN -b /tmp/sse-b.cookies http://127.0.0.1:8787/api/events > /tmp/sse-b 2>&1 & echo $! > /tmp/sse-b.pid")
    time.sleep(0.5)
    result = rpc(8787, "/tmp/sse-a.cookies", a_csrf, "secureboot.rebuild", {"root": "/tmp", "password": "secret"})
    assert "error" not in result, result
    time.sleep(0.5)
    machine.succeed("kill $(cat /tmp/sse-a.pid) $(cat /tmp/sse-b.pid) 2>/dev/null || true")
    assert machine.succeed("grep -c 'secureboot-rebuild' /tmp/sse-a || true").strip() == "0"
    assert machine.succeed("grep -c 'secureboot-rebuild' /tmp/sse-b || true").strip() == "0"
    assert "one" in result["result"]["output"] and "two" in result["result"]["output"], result
    envelope = machine.succeed("grep -B2 -A6 'secureboot-rebuild' ${self}/server/src/http.rs")
    assert '"params": {' in envelope, envelope
    assert '"session": session_id' in envelope, envelope

    clear_logs()
    put("rebuild-mode", "slow")
    a_csrf = login(8787, "alice", "secret", "/tmp/sse-a2.cookies")
    b_csrf = login(8787, "alice", "secret", "/tmp/sse-b2.cookies")
    machine.succeed("nohup curl -sN -b /tmp/sse-a2.cookies http://127.0.0.1:8787/api/events > /tmp/sse-a2 2>&1 & echo $! > /tmp/sse-a2.pid")
    machine.succeed("nohup curl -sN -b /tmp/sse-b2.cookies http://127.0.0.1:8787/api/events > /tmp/sse-b2 2>&1 & echo $! > /tmp/sse-b2.pid")
    time.sleep(0.5)
    result = rpc(8787, "/tmp/sse-a2.cookies", a_csrf, "secureboot.rebuild", {"root": "/tmp", "password": "secret"})
    assert "error" not in result, result
    time.sleep(0.5)
    machine.succeed("kill $(cat /tmp/sse-a2.pid) $(cat /tmp/sse-b2.pid) 2>/dev/null || true")
    assert machine.succeed("grep -c 'secureboot-rebuild' /tmp/sse-a2 || true").strip() == "0"
    assert machine.succeed("grep -c 'secureboot-rebuild' /tmp/sse-b2 || true").strip() == "0"
  '';
}

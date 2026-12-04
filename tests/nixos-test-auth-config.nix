# INVENTORY: auth.1.4
# INVENTORY: auth.1.5
# INVENTORY: auth.2.3
# INVENTORY: auth.2.4
{
  self,
  pkgs,
  system,
}:
let
  package = self.packages.${system}.default;
  common = {
    imports = [ self.nixosModules.default ];
    system.stateVersion = "26.05";
    services.nix-web-gui.package = package;
    environment.systemPackages = [
      pkgs.curl
      pkgs.jq
    ];
  };
in
pkgs.testers.nixosTest {
  name = "nix-web-gui-auth-config";

  nodes.badpam = {
    imports = [ common ];
    services.nix-web-gui = {
      enable = true;
      pamService = "no-such-service";
    };
    users.users.alice = {
      isNormalUser = true;
      extraGroups = [ "wheel" ];
      password = "secret";
    };
  };

  nodes.altpam = {
    imports = [ common ];
    services.nix-web-gui = {
      enable = true;
      pamService = "alt-web";
    };
    security.pam.services.nix-web-gui.text = "auth required pam_deny.so";
    security.pam.services.alt-web.text = ''
      auth include system-auth
      account include system-auth
      password include system-auth
      session include system-auth
    '';
    users.users.alice = {
      isNormalUser = true;
      extraGroups = [ "wheel" ];
      password = "secret";
    };
  };

  nodes.permit = {
    imports = [ common ];
    services.nix-web-gui = {
      enable = true;
      pamService = "nwg-permit";
    };
    security.pam.services.nwg-permit.text = ''
      auth sufficient pam_permit.so
      account sufficient pam_permit.so
    '';
  };

  nodes.open = {
    imports = [ common ];
    services.nix-web-gui = {
      enable = true;
      allowedGroups = [ ];
    };
    users.users.carol = {
      isNormalUser = true;
      password = "secret";
    };
  };

  testScript = ''
    import json

    def login(node, username, password):
        body = '{"username":"%s","password":"%s"}' % (username, password)
        return node.succeed(
            "curl -sS -c /tmp/%s.cookies -X POST http://127.0.0.1:8787/api/login "
            "-H 'content-type: application/json' -d '%s'" % (username, body)
        )

    def login_status(node, username, password):
        body = '{"username":"%s","password":"%s"}' % (username, password)
        status = node.succeed(
            "curl -sS -o /tmp/login.body -w '%%{http_code}' -X POST http://127.0.0.1:8787/api/login "
            "-H 'content-type: application/json' -d '%s'" % body
        ).strip()
        return status, node.succeed("cat /tmp/login.body")

    start_all()

    for node in [badpam, altpam, permit, open]:
        node.wait_for_unit("nix-web-gui.service")
        node.wait_for_open_port(8787)

    altpam_response = login(altpam, "alice", "secret")
    altpam.log(altpam_response)
    assert '"username":"alice"' in altpam_response, altpam_response

    permit_response = login(permit, "ghost", "whatever")
    permit.log(permit_response)
    assert "unknown device account" in permit_response, permit_response

    open_response = login(open, "carol", "secret")
    open.log(open_response)
    assert '"username":"carol"' in open_response, open_response
    assert "account is not in an allowed group" not in open_response, open_response

    badpam_status, badpam_response = login_status(badpam, "alice", "secret")
    badpam.log("%s %s" % (badpam_status, badpam_response))
    assert badpam_status == "401", badpam_status
    assert json.loads(badpam_response)["error"] == "invalid username or password", badpam_response
  '';
}

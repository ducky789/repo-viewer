# VM test of the NixOS module: `nix build .#checks.x86_64-linux.module`.
self:
{ pkgs, ... }:
{
  name = "repo-viewer";

  nodes.machine =
    { pkgs, ... }:
    {
      imports = [ self.nixosModules.default ];
      environment.systemPackages = [
        pkgs.git
        pkgs.curl
      ];
      users.users.git = {
        isSystemUser = true;
        group = "git";
        home = "/srv/git";
        createHome = true;
      };
      users.groups.git = { };
      services.repo-viewer = {
        enable = true;
        instances.demo = {
          repository = "/srv/git/demo";
          user = "git";
          port = 3000;
          baseUrl = "http://machine:3000";
        };
      };
      # The repository is created by the test script.
      systemd.services.repo-viewer-demo.wantedBy = pkgs.lib.mkForce [ ];
    };

  testScript = ''
    machine.wait_for_unit("multi-user.target")
    machine.succeed(
        "sudo -u git sh -c 'git init -q -b main /srv/git/demo"
        " && cd /srv/git/demo && echo hello > README.md && git add README.md"
        " && git -c user.name=t -c user.email=t@example.com commit -q -m init'"
    )
    machine.systemctl("start repo-viewer-demo")
    machine.wait_for_open_port(3000)
    page = machine.succeed("curl -sf http://127.0.0.1:3000/")
    assert "hello" in page, page
    feed = machine.succeed("curl -sf http://127.0.0.1:3000/tags.atom")
    assert "http://machine:3000/tags.atom" in feed, feed
  '';
}

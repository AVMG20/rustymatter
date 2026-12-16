"""Seeds the local Mattermost test server. Idempotent. Test-only credentials."""
import json, sys, urllib.request, urllib.error
URL = sys.argv[1]; PW = "Rustymatter-1"
def call(method, path, body=None, token=None):
    req = urllib.request.Request(URL + "/api/v4" + path, method=method, data=json.dumps(body).encode() if body is not None else None)
    req.add_header("Content-Type", "application/json")
    if token: req.add_header("Authorization", "Bearer " + token)
    try:
        with urllib.request.urlopen(req) as r:
            return json.loads(r.read() or b"{}"), r.headers
    except urllib.error.HTTPError as e:
        return {"error": json.loads(e.read() or b"{}"), "status": e.code}, e.headers
def login(u):
    _, h = call("POST", "/users/login", {"login_id": u, "password": PW}); return h.get("Token")
USERS = [("alex", "Alex", "Harlow"), ("bruno", "Bruno", "Castaneda"), ("dylan", "Dylan", "Morrow"), ("cleo", "Cleo", "Hartwell")]
admin = None
for u, f, l in USERS:  # the first user created becomes system admin; the rest are created by the admin
    call("POST", "/users", {"email": u + "@example.test", "username": u, "password": PW, "first_name": f, "last_name": l}, admin)
    admin = admin or login(u)
tok = {u: login(u) for u, _, _ in USERS}
assert all(tok.values()), "login failed"
ids = {u: call("GET", "/users/me", token=t)[0]["id"] for u, t in tok.items()}
call("PUT", "/config/patch", {"ServiceSettings": {"EnablePersonalAccessTokens": True, "EnableCustomEmoji": True, "CollapsedThreads": "default_off", "EnableBotAccountCreation": True},
                              "TeamSettings": {"EnableOpenServer": True, "TeammateNameDisplay": "full_name"}, "EmailSettings": {"RequireEmailVerification": False}}, admin)
teams = {}
for name, disp in [("tidewater", "Tidewater"), ("lumen", "Lumen")]:
    t, _ = call("POST", "/teams", {"name": name, "display_name": disp, "type": "O"}, admin)
    if "id" not in t: t, _ = call("GET", "/teams/name/" + name, token=admin)
    teams[name] = t["id"]
    for u in ids: call("POST", f"/teams/{t['id']}/members", {"team_id": t["id"], "user_id": ids[u]}, admin)
def channel(team, name, disp, typ="O", purpose=""):
    c, _ = call("POST", "/channels", {"team_id": teams[team], "name": name, "display_name": disp, "type": typ, "purpose": purpose, "header": "Header with a [link](https://example.com) and :tada:"}, admin)
    if "id" not in c: c, _ = call("GET", f"/teams/{teams[team]}/channels/name/{name}", token=admin)
    for u in ids: call("POST", f"/channels/{c['id']}/members", {"user_id": ids[u]}, admin)
    return c["id"]
dev = channel("tidewater", "dev", "Dev", purpose="Development chatter")
rnd = channel("tidewater", "random", "Random")
sec = channel("tidewater", "secret-plans", "Secret plans", "P")
long = channel("tidewater", "long-history", "Long history", purpose="2000 posts to test paging")
call("POST", "/channels", {"team_id": teams["lumen"], "name": "support", "display_name": "Support", "type": "O"}, admin)
def post(u, ch, msg, root=""):
    p, _ = call("POST", "/posts", {"channel_id": ch, "message": msg, "root_id": root}, tok[u]); return p.get("id")
marker, _ = call("GET", f"/channels/{dev}/posts?per_page=1", token=admin)
if not marker.get("order") or len(marker["order"]) < 1 or call("GET", f"/channels/{long}/stats", token=admin)[0].get("member_count", 0) and len(call("GET", f"/channels/{long}/posts?per_page=5", token=admin)[0].get("order", [])) < 5:
    r = post("bruno", dev, "The new onboarding screens are on staging: https://example.com/welcome")
    post("alex", dev, "Looks good. Step two has a lot of text though. Can we drop the **second paragraph**?", r)
    post("dylan", dev, "Agreed, nobody reads that far. :+1:", r)
    post("bruno", dev, "Dropped it, and shortened the title:\n```swift\nlet title = \"Pick a workspace\"\n```")
    post("alex", dev, "| Column | Value |\n|---|---:|\n| a | 1 |\n| b | 22 |\n\n> quoted text\n\n- [x] done\n- [ ] todo\n1. one\n2. two")
    post("dylan", dev, "@alex can you check the Dutch strings in ~random before it goes out? #release")
    p = post("cleo", rnd, "🎉"); call("POST", "/reactions", {"user_id": ids["alex"], "post_id": p, "emoji_name": "tada"}, tok["alex"]); call("POST", "/reactions", {"user_id": ids["bruno"], "post_id": p, "emoji_name": "tada"}, tok["bruno"])
    post("alex", sec, "Private channel message")
    for i in range(2000): post(("alex", "bruno", "dylan")[i % 3 if i % 7 else 0], long, f"History message {i + 1}" + (" with a longer body that wraps over multiple lines when the window is narrow enough to need it." if i % 5 == 0 else ""))
    for a, b in [("alex", "bruno"), ("alex", "dylan"), ("alex", "alex")]:
        d, _ = call("POST", "/channels/direct", [ids[a], ids[b]], tok[a]); post(b, d["id"], f"Hi {a}, this is {b}."); post(a, d["id"], "Hello!")
    g, _ = call("POST", "/channels/group", [ids["alex"], ids["bruno"], ids["cleo"]], tok["alex"]); post("cleo", g["id"], "Group message from Cleo")
    call("PUT", f"/users/{ids['bruno']}/status", {"user_id": ids["bruno"], "status": "away"}, tok["bruno"])
    call("PUT", f"/users/{ids['dylan']}/status", {"user_id": ids["dylan"], "status": "dnd"}, tok["dylan"])
print("seeded:", URL, "users:", ", ".join(ids), "password:", PW)

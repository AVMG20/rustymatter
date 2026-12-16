"""Seeds the demo team "Quillfish Labs" on the LOCAL test server for screenshots.
Invented people only. Idempotent: posts are created once; avatars, statuses and read state are
reset on every run so screenshots always start from the same unread badges.
  python3 -I scripts/demo-seed.py http://127.0.0.1:8065 <admin token> <assets dir> [--reset]
--reset deletes every post in the demo team and its DMs, then seeds again (fresh timestamps)."""
import json, sys, time, uuid, urllib.request, urllib.error

URL, ADMIN, ASSETS = sys.argv[1], sys.argv[2], sys.argv[3]
RESET = "--reset" in sys.argv
assert URL.startswith(("http://127.0.0.1", "http://localhost")), "demo data only goes to the local test server"
PW = "Quillfish-demo-1"  # throwaway password for the local Docker server
TEAM, TEAM_DISP = "quillfish", "Quillfish Labs"
# username, first, last, avatar colour, status, custom status (emoji, text)
PEOPLE = [
    ("mira", "Mira", "Castell", "7a5af5", "online", ("art", "Drawing tide charts")),
    ("tomas", "Tomás", "Reyes", "2f9e8f", "online", ("calendar", "In meetings until 3")),
    ("priya", "Priya", "Nandakumar", "d0743c", "online", ("rocket", "Release week")),
    ("oskar", "Oskar", "Lindqvist", "3b7dd8", "dnd", ("headphones", "Focus time")),
    ("hana", "Hana", "Mori", "c2447a", "online", ("coffee", "Coffee first")),
    ("felix", "Felix", "Achterberg", "5d8a3a", "away", ("house", "Working from home")),
    ("juno", "Juno", "Adeyemi", "a06a2c", "offline", ("airplane", "Flying to Lisbon")),
]


def call(method, path, body=None, token=None, raw=None, ctype="application/json"):
    data = raw if raw is not None else (json.dumps(body).encode() if body is not None else None)
    req = urllib.request.Request(URL + "/api/v4" + path, method=method, data=data)
    req.add_header("Content-Type", ctype)
    if token:
        req.add_header("Authorization", "Bearer " + token)
    try:
        with urllib.request.urlopen(req, timeout=30) as r:
            return json.loads(r.read() or b"{}"), r.headers
    except urllib.error.HTTPError as e:
        return {"error": (e.read() or b"")[:300].decode(errors="replace"), "status": e.code}, e.headers


def login(u):
    _, h = call("POST", "/users/login", {"login_id": u, "password": PW})
    return h.get("Token")


def multipart(fields, files):
    b = uuid.uuid4().hex
    out = b""
    for k, v in fields.items():
        out += f"--{b}\r\nContent-Disposition: form-data; name=\"{k}\"\r\n\r\n{v}\r\n".encode()
    for k, (name, data, mime) in files.items():
        out += f"--{b}\r\nContent-Disposition: form-data; name=\"{k}\"; filename=\"{name}\"\r\nContent-Type: {mime}\r\n\r\n".encode() + data + b"\r\n"
    return out + f"--{b}--\r\n".encode(), "multipart/form-data; boundary=" + b


# Server settings the demo needs. SiteName is what the app shows as the server name.
call("PUT", "/config/patch", {"TeamSettings": {"SiteName": TEAM_DISP, "EnableOpenServer": True, "TeammateNameDisplay": "full_name"},
                              "ServiceSettings": {"EnableCustomEmoji": True, "CollapsedThreads": "default_off"},
                              "EmailSettings": {"RequireEmailVerification": False}}, ADMIN)

for u, first, last, *_ in PEOPLE:
    call("POST", "/users", {"email": f"{u}@quillfish.example", "username": u, "password": PW, "first_name": first, "last_name": last}, ADMIN)
tok = {u: login(u) for u, *_ in PEOPLE}
assert all(tok.values()), f"login failed: {[u for u, t in tok.items() if not t]}"
ids = {u: call("GET", "/users/me", token=t)[0]["id"] for u, t in tok.items()}
me = "mira"

team, _ = call("POST", "/teams", {"name": TEAM, "display_name": TEAM_DISP, "type": "O"}, tok[me])
if "id" not in team:
    team, _ = call("GET", f"/teams/name/{TEAM}", token=ADMIN)
tid = team["id"]
for u in ids:
    call("POST", f"/teams/{tid}/members", {"team_id": tid, "user_id": ids[u]}, tok[me])


def channel(name, disp, typ="O", purpose="", header="", members=None):
    c, _ = call("POST", "/channels", {"team_id": tid, "name": name, "display_name": disp, "type": typ, "purpose": purpose, "header": header}, tok[me])
    if "id" not in c:
        c, _ = call("GET", f"/teams/{tid}/channels/name/{name}?include_deleted=true", token=ADMIN)
    for u in members or ids:
        call("POST", f"/channels/{c['id']}/members", {"user_id": ids[u]}, tok[me])
    return c["id"]


ch = {
    "town": channel("town-square", "Town Square"),
    "off": channel("off-topic", "Off-Topic"),
    "eng": channel("engineering", "Engineering", purpose="Code, builds and reviews", header="Repo, CI status and on-call rota in the pinned messages"),
    "design": channel("design", "Design", purpose="Mockups and feedback"),
    "rel": channel("releases", "Releases", purpose="What ships when", header="Next: **2.4** on Thursday"),
    "sup": channel("support", "Support", purpose="Questions from users"),
    "plan": channel("offsite-planning", "Offsite planning", "P", members=["mira", "hana", "juno", "felix"]),
}


def dm(a, b):
    d, _ = call("POST", "/channels/direct", [ids[a], ids[b]], tok[a])
    return d["id"]


dms = {"tomas": dm(me, "tomas"), "hana": dm(me, "hana"), "priya": dm(me, "priya")}
gm, _ = call("POST", "/channels/group", [ids[me], ids["oskar"], ids["felix"]], tok[me])
dms["group"] = gm["id"]
all_channels = list(ch.values()) + list(dms.values())


def posts_in(cid):
    out, page = [], 0
    while True:
        r, _ = call("GET", f"/channels/{cid}/posts?per_page=200&page={page}", token=ADMIN)
        order = r.get("order", [])
        out += [r["posts"][i] for i in order]
        if len(order) < 200:
            return out
        page += 1


if RESET:
    for cid in all_channels:
        for p in posts_in(cid):
            call("DELETE", f"/posts/{p['id']}", token=ADMIN)
    print("reset: deleted demo posts")

seeded = any(p.get("type", "") == "" for p in posts_in(ch["eng"]))
NOW = int(time.time() * 1000)
MIN = 60_000


def post(u, cid, minutes_ago, msg, root="", files=()):
    file_ids = []
    for f in files:
        name, mime = f
        with open(f"{ASSETS}/{name}", "rb") as fh:
            body, ctype = multipart({"channel_id": cid}, {"files": (name, fh.read(), mime)})
        r, _ = call("POST", "/files", token=tok[u], raw=body, ctype=ctype)
        file_ids += [i["id"] for i in r.get("file_infos", [])]
    p, _ = call("POST", "/posts", {"channel_id": cid, "message": msg, "root_id": root, "file_ids": file_ids, "create_at": NOW - minutes_ago * MIN}, tok[u])
    assert "id" in p, p
    return p["id"]


def react(pid, *who_emoji):
    for u, e in who_emoji:
        call("POST", "/reactions", {"user_id": ids[u], "post_id": pid, "emoji_name": e}, tok[u])


if not seeded:
    # Posts with past timestamps need system admin rights; demo users get them only while seeding.
    for u in ids:
        call("PUT", f"/users/{ids[u]}/roles", {"roles": "system_user system_admin"}, ADMIN)
    try:
        post("hana", ch["town"], 2900, "Welcome to the new chat server, everyone! Each area has its own channel in the sidebar. Ask in ~support if something is missing.")
        post("juno", ch["town"], 2880, "Thanks Hana! Notifications finally work on my laptop. :tada:")

        post("felix", ch["eng"], 1250, "Heads up: the station fixtures moved to `fixtures/tides/`. Run `cargo test -p tide-core` after you rebase.")
        root = post("oskar", ch["eng"], 1100, "PR #142 moves tide parsing off the UI thread. The parser now returns all tides for a station in one go:\n"
                    "```rust\npub fn parse_station(raw: &str) -> Result<Vec<Tide>, ParseError> {\n    raw.lines()\n        .filter(|l| !l.starts_with('#'))\n"
                    "        .map(Tide::from_line)\n        .collect()\n}\n```\nIt's small, reviews welcome.")
        post("priya", ch["eng"], 1085, "Looks clean. Should it skip blank lines too? The Brest file ends with two.", root)
        post("oskar", ch["eng"], 1070, "Good catch. Added `.filter(|l| !l.trim().is_empty())` and a test for it.", root)
        fast = post("tomas", ch["eng"], 1010, "Ran it against all 312 stations: parsing went from **840 ms** to **95 ms** on my laptop.", root)
        react(fast, ("priya", "tada"), ("oskar", "tada"), ("felix", "fire"))
        post("felix", ch["eng"], 990, "Approved. Merge when CI is green.", root)
        red = post("tomas", ch["eng"], 600, "CI on `main` is red because of a flaky snapshot test. I muted it for now and opened #148 to fix it properly.")
        react(red, ("oskar", "eyes"), ("mira", "pray"))
        post("priya", ch["eng"], 125, "Quick build question: do we still need the legacy sync flag?\n```sh\ncargo build --release --features legacy-sync\n```")
        ok = post("felix", ch["eng"], 112, "No, that went away in 2.2. A plain `cargo build --release` is enough now.")
        react(ok, ("priya", "+1"), ("mira", "+1"))
        post("oskar", ch["eng"], 48, "Pairing with Priya on the widget refresh this afternoon. Join us in the usual call if you like.")

        post("mira", ch["design"], 1400, "New tide chart colours are in the design file. High water uses the accent blue, low water a muted teal.")
        post("juno", ch["design"], 1385, "Much easier to read at night. Can the *now* marker be a bit thicker?")
        post("mira", ch["design"], 1370, "Sure, 3 px it is.")
        post("hana", ch["design"], 32, "Feedback from the beta: people like the dark chart, but the labels are too small on tablets.")
        post("juno", ch["design"], 21, "I can take the tablet label sizes tomorrow.")

        pin = post("priya", ch["rel"], 2000, "**Release checklist for 2.4**\n- [x] Bump the version in `Cargo.toml`\n- [x] Update the changelog\n- [ ] Store screenshots\n- [ ] Tag `v2.4.0` and push\n\nPinned so we can tick things off.")
        call("POST", f"/posts/{pin}/pin", token=tok["priya"])
        beta = post("tomas", ch["rel"], 90, "The 2.4 beta is out to testers!", files=[("ship-it.gif", "image/gif")])
        react(beta, ("priya", "rocket"), ("hana", "rocket"), ("oskar", "rocket"), ("juno", "heart"))
        post("priya", ch["rel"], 15, "@mira could you export the store screenshots from the new chart designs today?")

        photo = post("juno", ch["off"], 1500, "Sunset from Friday's offsite. Thanks for organising, @hana!", files=[("coast.png", "image/png")])
        react(photo, ("hana", "heart_eyes"), ("felix", "heart_eyes"), ("mira", "sunny"))
        post("felix", ch["off"], 1480, "That was a good day. Next time we bring a kite.")
        post("oskar", ch["off"], 240, "Who left a sourdough starter in the office fridge? It is growing.")
        g = post("hana", ch["off"], 230, "Guilty. His name is Gerald and he's coming home with me tonight. :bread:")
        react(g, ("oskar", "joy"), ("tomas", "joy"), ("juno", "joy"))

        post("hana", ch["sup"], 300, "A user reports that tide times switch to UTC after they change the phone's time zone. Can anyone reproduce?")
        post("tomas", ch["sup"], 282, "Yes, on Android 14. The widget caches the offset at boot. I'll look at it after lunch.")
        post("hana", ch["sup"], 62, "Two more reports this morning, same issue.")

        post("hana", ch["plan"], 3000, "The venue for March is booked: 14 people, two nights.")
        post("felix", ch["plan"], 2950, "I'll sort out the train tickets.")

        post("mira", dms["tomas"], 1300, "Thanks for the review yesterday!")
        post("tomas", dms["tomas"], 1295, "Any time.")
        post("tomas", dms["tomas"], 8, "Got a minute for the widget colours? I put two options in ~design.")
        post("hana", dms["hana"], 500, "Lunch at 12:30?")
        post("mira", dms["hana"], 498, "Yes! The usual place?")
        post("hana", dms["hana"], 497, ":+1:")
        post("oskar", dms["group"], 700, "Board game night on Thursday?")
        post("felix", dms["group"], 690, "I'm in.")
        post("mira", dms["group"], 680, "Count me in, I'll bring snacks.")
    finally:
        for u in ids:
            call("PUT", f"/users/{ids[u]}/roles", {"roles": "system_user"}, ADMIN)
    print("seeded demo posts")

# Membership notices ("x added to the channel") would sit below the back-dated history: drop them.
for cid in all_channels:
    for p in posts_in(cid):
        if p.get("type", "").startswith("system_"):
            call("DELETE", f"/posts/{p['id']}", token=ADMIN)

# Avatars, presence and custom statuses: reset on every run.
for u, first, last, colour, status, (emoji, text) in PEOPLE:
    with open(f"{ASSETS}/{u}.png", "rb") as fh:
        body, ctype = multipart({}, {"image": (f"{u}.png", fh.read(), "image/png")})
    call("POST", f"/users/{ids[u]}/image", token=tok[u], raw=body, ctype=ctype)
    call("PUT", f"/users/{ids[u]}/status", {"user_id": ids[u], "status": status}, tok[u])
    call("PUT", "/users/me/status/custom", {"emoji": emoji, "text": text}, tok[u])

# Mira's preferences: collapsed reply threads on, the DMs visible in the sidebar.
prefs = [{"user_id": ids[me], "category": "display_settings", "name": "collapsed_reply_threads", "value": "on"}]
prefs += [{"user_id": ids[me], "category": "direct_channel_show", "name": ids[u], "value": "true"} for u in ("tomas", "hana", "priya")]
prefs += [{"user_id": ids[me], "category": "group_channel_show", "name": dms["group"], "value": "true"}]
call("PUT", f"/users/{ids[me]}/preferences", prefs, tok[me])

# Read state: everything read, then unread from the newest posts in a few channels.
for cid in all_channels:
    call("POST", "/channels/members/me/view", {"channel_id": cid}, tok[me])
for key in ("design", "rel", "sup"):
    unread = [p for p in posts_in(ch[key]) if p["user_id"] != ids[me] and p.get("type", "") == "" and NOW - p["create_at"] < 120 * MIN]
    if unread:
        first = min(unread, key=lambda p: p["create_at"])
        call("POST", f"/users/{ids[me]}/posts/{first['id']}/set_unread", token=tok[me])
newest_dm = [p for p in posts_in(dms["tomas"]) if p["user_id"] == ids["tomas"]]
if newest_dm:
    call("POST", f"/users/{ids[me]}/posts/{max(newest_dm, key=lambda p: p['create_at'])['id']}/set_unread", token=tok[me])

json.dump({"team_id": tid, "users": ids, "channels": ch, "dms": dms, "password": PW}, open("/tmp/rm-demo.json", "w"), indent=1)
print("demo ready: team", TEAM_DISP, "users:", ", ".join(ids), "| ids in /tmp/rm-demo.json")

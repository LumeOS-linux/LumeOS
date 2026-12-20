#!/usr/bin/env python3
"""Which model can point? Asks models to find labelled targets on real pages and scores the
answer against the DOM. Run it before changing who aims, or when a new model comes out.

    aim.py capture                      screenshots + ground truth (isolated headless Chrome)
    aim.py coords elements haiku terra  compare ways of aiming

  coords    the realtime model answers x,y          (what Dive used to do)
  elements  the realtime model picks from a list    (what Dive does when the app has a tree)
  haiku     Claude Haiku through the CLI            (visual specialist)
  terra     gpt-6.1-terra                           (visual backup)
"""
import asyncio, base64, io, json, os, pathlib, random, statistics, subprocess, sys, tempfile, time, urllib.request

import websockets
from PIL import Image

CACHE = pathlib.Path.home() / ".cache/lume-dive-bench/pages"
W, H, SCALE = 2560, 1440, 1.5
SEEN = (1536, 864)  # what the models get
PER_PAGE = int(os.environ.get("N", "4"))
MODEL = os.environ.get("MODEL", "gpt-realtime-2.1")
PAGES = {
    "amazon": "https://www.amazon.com.br/",
    "github": "https://github.com/tokio-rs/tokio",
    "wikipedia": "https://pt.wikipedia.org/wiki/Linux",
    "hn": "https://news.ycombinator.com/",
}
FIND = r"""(()=>{const out=[],seen={};
for(const e of document.querySelectorAll('a[href],button,input:not([type=hidden]),select,textarea,[role=button],[role=link],[role=tab],[role=menuitem],[role=checkbox],[role=combobox]')){
 const r=e.getBoundingClientRect();
 if(r.width<8||r.height<8||r.left<0||r.top<0||r.right>innerWidth||r.bottom>innerHeight)continue;
 const t=document.elementFromPoint(r.left+r.width/2,r.top+r.height/2);
 if(!t||!(e.contains(t)||t.contains(e)))continue;
 const n=(e.getAttribute('aria-label')||e.placeholder||e.innerText||e.title||e.value||'').trim().replace(/\s+/g,' ');
 if(n.length<3||n.length>70)continue;
 out.push({name:n,role:e.getAttribute('role')||e.tagName.toLowerCase(),x:r.left,y:r.top,w:r.width,h:r.height});seen[n]=(seen[n]||0)+1}
return out.map(o=>({...o,unique:seen[o.name]==1}))})()"""
LOCATE = (
    "You locate UI elements in screenshots for a desktop assistant. Reply with ONLY compact JSON: "
    '{"found":true,"x":<int>,"y":<int>} in image pixels at the centre of the element, or {"found":false}.'
)


def key():
    return (pathlib.Path.home() / ".config/lumeos/openai.key").read_text().strip()


async def capture():
    CACHE.mkdir(parents=True, exist_ok=True)
    profile = tempfile.TemporaryDirectory(prefix="dive-aim-", ignore_cleanup_errors=True)
    chrome = subprocess.Popen(
        ["google-chrome-stable", "--headless=new", f"--user-data-dir={profile.name}", "--remote-debugging-port=9377",
         "--no-first-run", "--hide-scrollbars", "--lang=pt-BR", "about:blank"],
        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    try:
        for _ in range(50):
            try:
                tabs = json.load(urllib.request.urlopen("http://127.0.0.1:9377/json"))
                break
            except OSError:
                await asyncio.sleep(0.2)
        async with websockets.connect(next(t for t in tabs if t["type"] == "page")["webSocketDebuggerUrl"], max_size=None) as ws:
            count = 0

            async def call(method, **params):
                nonlocal count
                count += 1
                await ws.send(json.dumps({"id": count, "method": method, "params": params}))
                while (reply := json.loads(await ws.recv())).get("id") != count:
                    pass
                return reply["result"]

            await call("Page.enable")
            await call("Emulation.setDeviceMetricsOverride", width=W, height=H, deviceScaleFactor=SCALE, mobile=False)
            for name, url in PAGES.items():
                await call("Page.navigate", url=url)
                await asyncio.sleep(6)
                found = (await call("Runtime.evaluate", expression=FIND, returnByValue=True))["result"]["value"]
                shot = (await call("Page.captureScreenshot", format="png"))["data"]
                (CACHE / f"{name}.png").write_bytes(base64.b64decode(shot))
                (CACHE / f"{name}.json").write_text(json.dumps(found, ensure_ascii=False))
                print(f"{name}: {len(found)} elements")
    finally:
        chrome.kill()
        chrome.wait()
        profile.cleanup()


async def realtime(image, text, tool):
    url = f"wss://api.openai.com/v1/realtime?model={MODEL}"
    async with websockets.connect(url, additional_headers={"Authorization": f"Bearer {key()}"}, max_size=None) as ws:
        await ws.send(json.dumps({"type": "session.update", "session": {
            "type": "realtime", "output_modalities": ["text"], "tools": [tool], "tool_choice": "required",
            "instructions": "You control a desktop. Call the tool to click exactly the requested element."}}))
        content = [{"type": "input_image", "image_url": f"data:image/jpeg;base64,{image}"}] if image else []
        await ws.send(json.dumps({"type": "conversation.item.create", "item": {
            "type": "message", "role": "user", "content": [*content, {"type": "input_text", "text": text}]}}))
        started = time.time()
        await ws.send(json.dumps({"type": "response.create"}))
        while True:
            event = json.loads(await asyncio.wait_for(ws.recv(), 30))
            if event["type"] == "response.function_call_arguments.done":
                return json.loads(event["arguments"]), time.time() - started
            if event["type"] in ("error", "response.done"):
                raise RuntimeError(json.dumps(event)[:200])


def tool(name, **fields):
    return {"type": "function", "name": name, "description": name, "parameters": {
        "type": "object", "required": list(fields), "properties": {k: {"type": v} for k, v in fields.items()}}}


async def coords(image, elements, target):
    ask = f'Click "{target["name"]}". x and y go from 0 to 1000 across the image.'
    answer, took = await realtime(image, ask, tool("click", x="number", y="number"))
    return answer["x"] * W / 1000, answer["y"] * H / 1000, took


async def elements_list(image, elements, target):
    listed = "\n".join(f"{i}|{e['role']}|{e['name']}" for i, e in enumerate(elements))
    answer, took = await realtime(None, f'{listed}\n\nClick "{target["name"]}"', tool("click_element", id="integer"))
    e = elements[answer["id"]]
    return e["x"] + e["w"] / 2, e["y"] + e["h"] / 2, took


def from_pixels(text, took):
    answer = json.loads(text[text.index("{") : text.rindex("}") + 1])
    if not answer.get("found"):
        raise RuntimeError("not found")
    return answer["x"] * W / SEEN[0], answer["y"] * H / SEEN[1], took


async def haiku(image, elements, target):
    cli = await asyncio.create_subprocess_exec(
        "claude", "--print", "--verbose", "--input-format", "stream-json", "--output-format", "stream-json",
        "--strict-mcp-config", "--mcp-config", '{"mcpServers":{}}', "--tools", "", "--setting-sources", "",
        "--no-session-persistence", "--system-prompt", LOCATE, "--model", "haiku", "--effort", "low",
        stdin=-1, stdout=-1, stderr=-3, limit=2**26, cwd=tempfile.gettempdir())
    await asyncio.sleep(2)  # the daemon keeps its workers warm, so start-up is not part of the score
    content = [{"type": "image", "source": {"type": "base64", "media_type": "image/jpeg", "data": image}},
               {"type": "text", "text": f"Image {SEEN[0]}x{SEEN[1]}. Target: {target['name']}"}]
    started = time.time()
    cli.stdin.write((json.dumps({"type": "user", "message": {"role": "user", "content": content}}) + "\n").encode())
    await cli.stdin.drain()
    try:
        while (event := json.loads(await asyncio.wait_for(cli.stdout.readline(), 30))).get("type") != "result":
            pass
        return from_pixels(event["result"], time.time() - started)
    finally:
        cli.kill()


async def terra(image, elements, target):
    body = {"model": "gpt-6.1-terra", "instructions": LOCATE, "reasoning": {"effort": "none"}, "max_output_tokens": 100,
            "input": [{"role": "user", "content": [
                {"type": "input_image", "image_url": f"data:image/jpeg;base64,{image}", "detail": "high"},
                {"type": "input_text", "text": f"Image {SEEN[0]}x{SEEN[1]}. Target: {target['name']}"}]}]}
    request = urllib.request.Request("https://api.openai.com/v1/responses", json.dumps(body).encode(),
                                     {"Authorization": f"Bearer {key()}", "Content-Type": "application/json"})
    started = time.time()
    reply = json.load(await asyncio.to_thread(urllib.request.urlopen, request, None, 30))
    text = "".join(c.get("text", "") for o in reply["output"] if o["type"] == "message" for c in o["content"])
    return from_pixels(text, time.time() - started)


WAYS = {"coords": coords, "elements": elements_list, "haiku": haiku, "terra": terra}


async def compare(names):
    pick, jobs = random.Random(7), []
    for page in PAGES:
        elements = json.loads((CACHE / f"{page}.json").read_text())
        out = io.BytesIO()
        Image.open(CACHE / f"{page}.png").convert("RGB").resize(SEEN, Image.BILINEAR).save(out, "JPEG", quality=80)
        image, unique = base64.b64encode(out.getvalue()).decode(), [e for e in elements if e["unique"]]
        jobs += [(way, image, elements, t) for t in pick.sample(unique, min(PER_PAGE, len(unique))) for way in names]
    limit, results = {w: asyncio.Semaphore(4 if w == "haiku" else 8) for w in names}, {w: [] for w in names}

    async def one(way, image, elements, t):
        async with limit[way]:
            try:
                x, y, took = await WAYS[way](image, elements, t)
            except Exception as err:
                return results[way].append((False, None, None, f"{t['name']}: {err}"))
        hit = t["x"] <= x <= t["x"] + t["w"] and t["y"] <= y <= t["y"] + t["h"]
        off = ((x - t["x"] - t["w"] / 2) ** 2 + (y - t["y"] - t["h"] / 2) ** 2) ** 0.5
        results[way].append((hit, off, took, None if hit else f"{t['name']}: {off:.0f} px away"))

    await asyncio.gather(*[one(*j) for j in jobs])
    print(f"{'way':<10}{'hits':>7}{'off p50':>10}{'time p50':>10}")
    for way, rows in results.items():
        done = [r for r in rows if r[1] is not None]
        mid = lambda i: statistics.median(r[i] for r in done) if done else float("nan")
        print(f"{way:<10}{sum(r[0] for r in rows):>4}/{len(rows)}{mid(1):>7.0f} px{mid(2):>8.2f} s  {[r[3] for r in rows if r[3]][:2] or ''}")


if __name__ == "__main__":
    wanted = sys.argv[1:]
    if wanted == ["capture"]:
        asyncio.run(capture())
    elif wanted and all(w in WAYS for w in wanted):
        asyncio.run(compare(wanted))
    else:
        sys.exit(__doc__)

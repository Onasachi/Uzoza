"""Generate the README's colour diagrams as SVGs. Run: python3 docs/img/diagrams.py"""
import sys
from html import escape

import os

OUT = sys.argv[1] if len(sys.argv) > 1 else os.path.dirname(os.path.abspath(__file__))

SANS = "-apple-system, BlinkMacSystemFont, 'Segoe UI', Helvetica, Arial, sans-serif"
MONO = "SFMono-Regular, Menlo, Consolas, 'Liberation Mono', monospace"

# One palette for every diagram: a colour always means the same party.
C = {
    "owner": ("#2563eb", "#dbeafe", "#1e3a8a"),
    "agent": ("#ea580c", "#ffedd5", "#7c2d12"),
    "provider": ("#7c3aed", "#ede9fe", "#4c1d95"),
    "payee": ("#16a34a", "#dcfce7", "#14532d"),
    "rail": ("#4f46e5", "#eef2ff", "#1e1b4b"),
    "vault": ("#0d9488", "#ccfbf1", "#134e4a"),
    "mandate": ("#d97706", "#fef3c7", "#78350f"),
    "admin": ("#475569", "#f1f5f9", "#0f172a"),
    "gray": ("#6b7280", "#f3f4f6", "#374151"),
}


class Svg:
    def __init__(self, w, h, title):
        self.w, self.h, self.parts = w, h, []
        self.title = title

    def add(self, s):
        self.parts.append(s)

    def text(self, x, y, s, size=13, fill="#1f2937", anchor="start", weight="normal",
             family=SANS, style="normal", halo=False):
        h = ' stroke="#ffffff" stroke-width="5" stroke-linejoin="round" paint-order="stroke"' if halo else ""
        self.add(f'<text x="{x}" y="{y}" font-size="{size}" fill="{fill}" text-anchor="{anchor}" '
                 f'font-weight="{weight}" font-family="{family}" font-style="{style}"{h}>{escape(s)}</text>')

    def rect(self, x, y, w, h, fill, stroke=None, rx=10, sw=1.5, dash=None):
        st = f' stroke="{stroke}" stroke-width="{sw}"' if stroke else ""
        da = f' stroke-dasharray="{dash}"' if dash else ""
        self.add(f'<rect x="{x}" y="{y}" width="{w}" height="{h}" rx="{rx}" fill="{fill}"{st}{da}/>')

    def arrow(self, x1, y1, x2, y2, color, sw=2.2, dash=None):
        mid = "m" + color.lstrip("#")
        da = f' stroke-dasharray="{dash}"' if dash else ""
        self.add(f'<line x1="{x1}" y1="{y1}" x2="{x2}" y2="{y2}" stroke="{color}" stroke-width="{sw}"'
                 f'{da} marker-end="url(#{mid})"/>')

    def card(self, x, y, w, h, key, title, rx=10, head=34, title_size=15):
        main, light, _ = C[key]
        self.rect(x, y, w, h, light, main, rx=rx)
        self.add(f'<path d="M{x},{y + head} V{y + rx} Q{x},{y} {x + rx},{y} H{x + w - rx} '
                 f'Q{x + w},{y} {x + w},{y + rx} V{y + head} Z" fill="{main}"/>')
        self.text(x + w / 2, y + head / 2 + 5, title, size=title_size, fill="#ffffff",
                  anchor="middle", weight="bold")

    def save(self, name):
        colors = sorted({v[0] for v in C.values()})
        markers = "".join(
            f'<marker id="m{c.lstrip("#")}" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="7" '
            f'markerHeight="7" orient="auto-start-reverse"><path d="M0,0 L10,5 L0,10 z" fill="{c}"/></marker>'
            for c in colors)
        body = "\n".join(self.parts)
        svg = (f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {self.w} {self.h}" '
               f'width="{self.w}" height="{self.h}" role="img" aria-label="{escape(self.title)}">\n'
               f'<title>{escape(self.title)}</title>\n<defs>{markers}</defs>\n'
               f'<rect width="{self.w}" height="{self.h}" rx="18" fill="#ffffff"/>\n{body}\n</svg>\n')
        with open(f"{OUT}/{name}", "w") as f:
            f.write(svg)


def lifeline(s, x, y1, y2, key, label):
    main, light, dark = C[key]
    s.rect(x - 95, y1, 190, 44, main, rx=10)
    s.text(x, y1 + 28, label, size=15, fill="#ffffff", anchor="middle", weight="bold")
    s.add(f'<line x1="{x}" y1="{y1 + 44}" x2="{x}" y2="{y2}" stroke="{main}" stroke-width="2" '
          f'stroke-dasharray="5 5" opacity="0.55"/>')


# ---------------------------------------------------------------- architecture
def architecture():
    s = Svg(980, 650, "UZOZA architecture: funds live only in the on-chain rail program")
    rail = C["rail"]
    s.rect(20, 22, 940, 320, rail[1], rail[0], rx=16, sw=2)
    s.rect(40, 9, 172, 28, rail[0], rx=14)
    s.text(126, 28, "Vara L1 mainnet", size=13, fill="#ffffff", anchor="middle", weight="bold")
    s.text(40, 70, "UZOZA rail program", size=21, fill=rail[2], weight="bold")
    s.text(250, 70, "Sails · immutable · no admin path to funds", size=14, fill=rail[0])

    services = [
        ("vault", "Vault", ["create", "deposit", "withdraw", "close"], ["one asset each:", "VARA · WUSDT · WUSDC"]),
        ("mandate", "Mandate", ["grant", "revoke"], ["caps · expiry ·", "payee whitelist"]),
        ("payee", "Pay", ["pay", "pay_direct", "receipts"], ["one receipt", "per call_ref"]),
        ("provider", "Tab", ["open_tab", "draw", "close_tab", "claim"], ["prices under", "1 VARA"]),
        ("admin", "Admin", ["pause", "unpause", "raise caps", "add token", "hand over admin", "renounce"], []),
    ]
    for i, (key, name, items, caption) in enumerate(services):
        x, y = 40 + i * 182, 90
        s.card(x, y, 168, 196, key, name)
        for j, it in enumerate(items):
            s.text(x + 16, y + 62 + j * 22, it, size=13, fill="#1f2937", family=MONO)
        for j, cap in enumerate(caption):
            s.text(x + 16, y + 164 + j * 17, cap, size=11.5, fill=C[key][2], style="italic")

    s.text(40, 318, "Holds:", size=14, fill=rail[2], weight="bold")
    s.text(92, 318, "vault balances (VARA, WUSDT, WUSDC) · tab reservations · providers' sub-ED credits",
           size=14, fill=rail[0])

    parties = [
        ("owner", "Owner dashboard", ["owner's own browser", "SubWallet or Talisman", "signs every owner call"]),
        ("agent", "Agent machine", ["MCP server + SDK", "encrypted agent key,", "kept on the machine"]),
        ("provider", "Provider", ["service + SDK", "checks the receipt", "before serving"]),
        ("gray", "Indexer", ["ours", "holds no keys", "reads events only"]),
    ]
    links = [
        ("owner signs", "in own wallet"),
        ("agent key signs", "pay, open_tab;", "gas via voucher"),
        ("provider draws;", "paid in the reply"),
        ("reads events",),
    ]
    for i, ((key, title, lines), link) in enumerate(zip(parties, links)):
        x, y = 40 + i * 232, 452
        cx = x + 103
        main, light, dark = C[key]
        s.rect(x, y, 206, 128, light, main, rx=12, sw=2)
        s.text(cx, y + 30, title, size=16, fill=dark, anchor="middle", weight="bold")
        for j, ln in enumerate(lines):
            s.text(cx, y + 58 + j * 21, ln, size=13, fill="#374151", anchor="middle")
        if key == "gray":
            s.arrow(cx, 346, cx, y - 4, main, dash="6 5")
        else:
            s.arrow(cx, y - 2, cx, 348, main, sw=2.6)
        for j, ln in enumerate(link):
            s.text(cx + 12, 380 + j * 18, ln, size=12.5, fill=main, weight="bold" if j == 0 else "normal")

    s.rect(40, 600, 902, 34, "#fef9c3", "#ca8a04", rx=17)
    s.text(491, 622, "Voucher sponsor (ours): pays gas only, for the rail program only. Holds no user funds.",
           size=13.5, fill="#713f12", anchor="middle", weight="bold")
    s.save("architecture.svg")


# ---------------------------------------------------------------- value flow
def value_flow():
    s = Svg(980, 530, "Where value can move: every way in and out of a vault")
    v = C["vault"]
    s.rect(340, 36, 300, 372, v[1], v[0], rx=16, sw=2.2)
    s.text(490, 70, "Vault balance", size=19, fill=v[2], anchor="middle", weight="bold")
    s.text(490, 90, "VARA · WUSDT · WUSDC", size=12.5, fill=v[0], anchor="middle")

    def inflow(y, who, call, key, to_x=338):
        main = C[key][0]
        s.text(228, y + 5, who, size=13.5, fill=main, anchor="end", weight="bold")
        s.text(240, y - 7, call, size=12, fill=C[key][2], family=MONO)
        s.arrow(236, y, to_x, y, main)

    def outflow(y, call, who, key, from_x=642, note=None):
        main = C[key][0]
        s.arrow(from_x, y, 742, y, main)
        s.text(692, y - 8, call, size=12, fill=C[key][2], anchor="middle", family=MONO)
        if note:
            s.text(692, y + 18, note, size=11.5, fill=C[key][2], anchor="middle", style="italic")
        s.text(752, y + 5, who, size=14, fill=main, weight="bold")

    inflow(130, "owner", "create", "owner")
    inflow(168, "owner", "deposit", "owner")
    outflow(130, "withdraw", "owner", "owner")
    outflow(168, "close_vault", "owner", "owner")

    inflow(232, "agent", "pay", "agent")
    s.text(490, 226, "checks the mandate, then sends", size=13.5, fill=C["payee"][2], anchor="middle",
           weight="bold")
    s.text(490, 246, "bounce: credited back exactly", size=12, fill=C["gray"][0], anchor="middle",
           style="italic")
    outflow(232, "zero-gas send", "whitelisted payee", "payee", from_x=612)

    p = C["provider"]
    s.rect(362, 278, 256, 108, p[1], p[0], rx=10)
    s.text(490, 300, "open_tab reserves a limit", size=13, fill=p[2], anchor="middle", weight="bold")
    s.text(378, 324, "tab reservation", size=12.5, fill=p[0], weight="bold")
    s.text(378, 346, "undrawn → back to the vault", size=12.5, fill="#374151")
    s.text(378, 368, "sub-ED left at close → credits", size=12.5, fill="#374151")
    inflow(318, "owner / agent", "open_tab", "agent", to_x=360)
    outflow(324, "draw reply", "provider", "provider", from_x=620, note="once ≥ 1 VARA")
    outflow(368, "claim", "provider", "provider", from_x=620)

    g = C["payee"]
    s.text(228, 452, "payer", size=13.5, fill=C["agent"][0], anchor="end", weight="bold")
    s.arrow(236, 447, 742, 447, g[0], dash="8 5")
    s.text(490, 439, "pay_direct · the payer's own value, sent straight on · zero gas", size=12,
           fill=g[2], anchor="middle", family=MONO)
    s.text(752, 452, "payee", size=14, fill=g[0], weight="bold")

    s.text(490, 500, "Token vaults (WUSDT, WUSDC) take the same paths; the token program moves the tokens.",
           size=13, fill=C["gray"][2], anchor="middle", style="italic")
    s.save("value-flow.svg")


# ---------------------------------------------------------------- flow A
def flow_a():
    s = Svg(980, 660, "Flow A: direct pay, one message per call")
    A, P, R, Y = 130, 370, 610, 850
    for x, key, label in [(A, "agent", "Agent (MCP)"), (P, "provider", "Provider"),
                          (R, "rail", "UZOZA rail"), (Y, "payee", "Payee account")]:
        lifeline(s, x, 18, 636, key, label)

    def msg(x1, x2, y, key, top, bottom=None, dash=None):
        main, _, dark = C[key]
        s.arrow(x1, y, x2, y, main, dash=dash)
        cx = (x1 + x2) / 2
        s.text(cx, y - 9, top, size=13, fill=dark, anchor="middle", weight="bold", halo=True)
        if bottom:
            s.text(cx, y + 19, bottom, size=12, fill=main, anchor="middle", halo=True)

    msg(P, A + 4, 104, "provider", "1. quote: price, payee, call_ref")
    msg(A, R - 4, 166, "agent", "2. pay(vault, payee, amount, call_ref)",
        "signed by the agent key · gas from a voucher")

    r = C["rail"]
    s.rect(R - 88, 200, 176, 176, r[1], r[0], rx=10)
    s.text(R, 222, "checks, in order", size=13, fill=r[2], anchor="middle", weight="bold")
    for j, ln in enumerate(["paused?", "live mandate?", "payee whitelisted?", "per-payment, period,",
                            "lifetime caps?", "balance?", "call_ref unused?"]):
        s.text(R - 74, 246 + j * 18, ln, size=12, fill="#1f2937")

    msg(R + 4, Y - 4, 412, "payee", "debit, then send", "value · zero gas")
    msg(Y, R + 4, 462, "gray", "delivery reply", dash="6 5")
    msg(R, A + 4, 512, "rail", "record receipt · emit Paid(receipt)")
    msg(P, R - 4, 566, "provider", "3. check the receipt", "receipt_for, or the Paid event")
    msg(P, A + 4, 618, "provider", "4. serve the call")
    s.save("flow-a-direct-pay.svg")


# ---------------------------------------------------------------- flow B
def flow_b():
    s = Svg(980, 640, "Flow B: metered tab, for frequent calls")
    O, R, P = 170, 490, 810
    for x, key, label in [(O, "agent", "Owner or agent"), (R, "rail", "UZOZA rail"),
                          (P, "provider", "Provider")]:
        lifeline(s, x, 18, 620, key, label)

    def msg(x1, x2, y, key, top, bottom=None, family=MONO):
        main, _, dark = C[key]
        s.arrow(x1, y, x2, y, main)
        cx = (x1 + x2) / 2
        s.text(cx, y - 9, top, size=13, fill=dark, anchor="middle", weight="bold", family=family, halo=True)
        if bottom:
            s.text(cx, y + 19, bottom, size=12, fill=main, anchor="middle", halo=True)

    def note(y, lines, key="rail"):
        main, light, dark = C[key]
        h = 14 + 18 * len(lines)
        s.rect(R - 150, y, 300, h, light, main, rx=8)
        for j, ln in enumerate(lines):
            s.text(R, y + 20 + j * 18, ln, size=12.5, fill=dark, anchor="middle")

    msg(O, R - 4, 104, "agent", "open_tab", "vault, provider, limit, per_draw, expiry")
    note(136, ["reserves the limit from the vault", "schedules a delayed close at expiry"])

    p = C["provider"]
    s.rect(40, 200, 900, 236, "none", p[0], rx=12, sw=1.6, dash="7 5")
    s.rect(52, 190, 96, 22, p[0], rx=11)
    s.text(100, 205, "every call", size=12, fill="#ffffff", anchor="middle", weight="bold")

    msg(P, R + 4, 248, "provider", "draw(tab, price, call_ref)", "before serving")
    note(286, ["checks the per-draw cap and what is left;", "accrues, and pays out once ≥ 1 VARA is owed"])
    msg(R + 4, P - 4, 384, "payee", "paid in the draw's reply", "everything owed, at once", family=SANS)
    s.text(R, 424, "…repeats for each call…", size=12.5, fill=C["gray"][0], anchor="middle",
           style="italic", halo=True)

    msg(O, R - 4, 482, "agent", "close_tab", "any time, or the delayed close at expiry")
    note(514, ["undrawn → back to the vault balance"], key="vault")
    msg(R + 4, P - 4, 590, "provider", "sub-ED remainder → credits", "the provider calls claim_credits", family=SANS)
    s.save("flow-b-metered-tab.svg")


architecture()
value_flow()
flow_a()
flow_b()

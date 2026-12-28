# browser

A keyboard-driven WebKitGTK browser: vertical tabs, Tridactyl bindings, ad
blocking, dark mode, and PDFs that download instead of rendering. Native GTK4
chrome; JavaScript is injected only where a page has to cooperate.

## Build and run

```sh
direnv allow          # or: nix-shell
cargo run --release   # cargo run --release -- https://example.com
```

Use `--release`. A debug build is noticeably slower to scroll and takes
minutes over the filter lists.

Packaged build: `nix-build && ./result/bin/browser`. Tests: `cargo test`.

There is one window: running `browser <url>` again (or clicking a link in
another program) opens a tab in it. File paths work too.

GTK is told to draw with its GL renderer rather than Vulkan, because Mesa's
Vulkan driver for older Intel GPUs (Ivy Bridge, Haswell) is incomplete and
every page frame passes through it. To compare, start with
`GSK_RENDERER=vulkan`; an explicit `GSK_RENDERER` always wins.

## Configuration

`~/.config/browser/rc` is a list of ex commands — the same syntax you type
after `:`. A `"` standing on its own starts a comment. A line that fails is
reported in the status line and on stderr with its number; the rest still run.

```
set tabs.position left        " left | right
set tabs.width 260
set tabs.show always          " always | never | auto
set home https://duckduckgo.com
set search https://duckduckgo.com/?q=%s
set allowautofocus false      " true lets a page focus its search box on load
set restore_session true
set dark off                  " off | invert | reader
set colorscheme dark          " dark | light — what pages see as prefers-color-scheme
set smoothscroll true         " ease j/k/<C-d> instead of jumping
set media.h264only true       " prefer H.264 over VP9/AV1 (cheap to decode)
set adblock.frames all        " all | top — `top` is faster, misses in-frame ads
bind x tabclose
```

State lives in `~/.local/share/browser` (cookies, history, bookmarks, session,
allowlists) and `~/.cache/browser` (filter lists and the compiled blocker).
Nothing trims WebKit's disk cache on its own — `:clearcache` does, and reports
how much it dropped.

Restored tabs keep their title and icon but load when you first switch to them,
not at startup. Each tab gets its own web process, so a busy page cannot stall
scrolling in the others; closing the tab ends it. Popups opened by a script
share their opener's process, because sign-in windows have to report back to it.

What you type after `o`/`t` is a URL if it looks like a host, a file if the path
exists, and a search otherwise. `localhost`, IP addresses and `name:port` get
`http://`, everything else `https://`.

## Bindings

| Keys | Action |
| --- | --- |
| `j` `k` `h` `l`, `gg` `G`, `<C-d>` `<C-u>` `<C-f>` `<C-b>` | scroll (counts work: `10j`) — the pane you last clicked, else the page, else the largest scrollable pane |
| `H` `L`, `r` `R` | back/forward, reload/hard reload |
| `o` `O` `t` `T` `w` | open here / new tab; `O`/`T` prefill the current URL |
| `p` `P` | open the clipboard here / in a new tab |
| `d` `u`, `J` `K`, `gt` `gT`, `<count>gt`, `b` | close, undo close (with its back/forward list), switch, jump, buffer list |
| `A` | bookmark this page, or remove the bookmark |
| `yy`, `/` `n` `N`, `zi` `zo` `zz`, `gi` | yank URL, find, zoom, focus the first text field (straight into insert mode) |
| `f` `F` `;y` `;t` `;i` | hint: click, new tab, yank link, background tab, focus input |
| `gv` `gs` | toggle the sidebar, focus it (then `j`/`k`, Enter) |
| `:` | command line (Tab/Shift-Tab walk the completions, `↑`/`↓` is history) |
| `<S-Insert>` | ignore mode — every key goes to the page |
| `<Esc>` | leave insert/hint/sidebar mode, or a fullscreen video |
| middle-click, Ctrl-click | open the link in a background tab |

Completion for `:open` and friends matches every word you type against address
and title, in any order: addresses starting with it first, then bookmarks (★),
then the most recent.

## Commands

`:open :tabopen :bgopen :winopen :tabclose :undo :tabnext :tabprev :tabgoto
:tabmove ±n :buffer :bookmark :find :findnext :findprev :nohlsearch :zoom :clipboard
:hint :back :forward :reload :reloadhard :stop :set :bind :unbind :source
:mode :togglesidebar :sidebarfocus :focusinput :adblock :darkmode :clearcache
:quit :qall`

### Ad blocking

`:adblock update` fetches EasyList, EasyPrivacy and uBlock's filter list,
converts the network rules to WebKit's content-blocker JSON and compiles them
(a couple of minutes; the result is cached, so later starts are instant).
Element-hiding rules become a user stylesheet plus a per-domain injection.
YouTube serves ads from its own servers inside the video's own player data,
where the network blocker cannot reach them. On YouTube the browser instead
strips the ad fields from player responses before the player reads them,
hides ad slots in the feed and on watch pages, and, if an ad still starts,
mutes it, jumps to its end and presses Skip. `:adblock off` on youtube.com
turns all of that off.
`:adblock off` switches blocking off for the current site and recompiles;
`:adblock status` reports where things stand.

### Dark mode

Pages are first asked for their own dark theme: with `colorscheme dark` (the
default) WebKit answers `prefers-color-scheme: dark`, so Google, GitHub,
YouTube, Wikipedia and most large sites go dark natively, at no cost.

For pages that are still light, `:darkmode invert` is a CSS inversion that
needs nothing else, and `:darkmode update` downloads Dark Reader (MIT) once and
switches to it — slower to apply, but no per-frame filter, so it scrolls better
and looks better. Either engine checks the page's background once it is parsed
and leaves pages that are already dark alone (inverting those is what turned
Google white). `:darkmode off` / `on` toggles the current site, and the choice
is remembered in an allowlist.

### Video

WebKit plays media through GStreamer, which the Nix files now put on the
plugin path (base, good and bad: VP9, Opus, H.264 and AAC). `media.h264only`
hides VP9/AV1 from sites, so YouTube sends H.264, which is far cheaper to
decode on CPUs and GPUs from before ~2016. For hardware decoding on Intel
Ivy Bridge/Haswell, NixOS needs the VA-API driver:
`hardware.graphics.extraPackages = [ pkgs.intel-vaapi-driver ];`.

## Layout

| File | Role |
| --- | --- |
| `main.rs` | application entry, argv |
| `browser.rs` | window, layout, shared WebKit session, status and command line |
| `tabs.rs` | the tab model (a `GListStore` of `Tab` objects) |
| `sidebar.rs` | vertical tabs: `ListView`, drag reorder, middle-click close |
| `input.rs` | modes, key notation, counts, binding table |
| `commands.rs` | ex commands — one parser for rc, command line and bindings |
| `hints.rs` | hint mode and its injected script |
| `adblock.rs` | filter fetching, conversion, compilation, allowlist |
| `dark.rs` | GTK theming, CSS invert, Dark Reader |
| `downloads.rs` | PDF interception, destinations, progress |
| `session.rs` | session save/restore, history, bookmarks, completion ranking |
| `urls.rs` | what was typed → URL, file or search |
| `config.rs` | typed options behind `:set` |
| `index.html` | the new-tab page (installed to `share/browser/index.html`) |

## Known gaps

- Hints only cover the top document, not iframes.
- Tree-style tabs are modelled (`parent_id`) but not rendered.
- The content blocker is capped at 100k rules after de-duplication.
- `:winopen` opens a tab; there is one window per process.

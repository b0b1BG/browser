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

The whole project works on one window, running `browser <url>` again opens a tab in it.

## Configuration

`~/.config/browser/rc` is a list of example commands.

```
set tabs.position left        " left | right
set tabs.width 260
set tabs.show always          " always | never | auto
set home https://duckduckgo.com
set search https://duckduckgo.com/?q=%s
set allowautofocus false      " true lets a page focus its search box on load
set restore_session true
set dark off                  " off | invert | reader
set colorscheme dark          " dark | light - what pages see as prefers-color-scheme
set smoothscroll true         " ease j/k/<C-d> instead of jumping
set media.h264only true       " prefer H.264 over VP9/AV1 (cheap to decode)
set adblock.frames all        " all | top - `top` is faster, but misses in-frame ads
bind x tabclose
```

cookies, history, bookmarks, etc live in `~/.local/share/browser` and `~/.cache/browser`.

Restored tabs keep their title and icon but load when you first switch to them,
not at startup. Each tab gets its own web process, so a busy page cannot stall
scrolling in the others; closing the tab ends it. Popups opened by a script
share their opener's process, because sign-in windows have to report back to it.

## Bindings

| Keys | Action |
| --- | --- |
| `j` `k` `h` `l`, `gg` `G`, `<C-d>` `<C-u>` `<C-f>` `<C-b>` | scroll (counts work: `10j`) - the pane you last clicked, else the page, else the largest scrollable pane |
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

## Commands

`:open :tabopen :bgopen :winopen :tabclose :undo :tabnext :tabprev :tabgoto
:tabmove ±n :buffer :bookmark :find :findnext :findprev :nohlsearch :zoom :clipboard
:hint :back :forward :reload :reloadhard :stop :set :bind :unbind :source
:mode :togglesidebar :sidebarfocus :focusinput :adblock :darkmode :clearcache
:quit :qall`

### Ad blocking

`:adblock update` fetches EasyList, EasyPrivacy and uBlock's filter list,
converts the network rules to WebKit's content-blocker JSON and compiles them
. Its results are cached.
Element-hiding rules become a user stylesheet plus a per-domain injection.
Adblock on youtube can still be buggy as its a work in progress.
`:adblock off` switches blocking off for the current site and recompiles;
`:adblock status` reports where things stand.

### Video

Getting some sites videos to work was also a hassle (Youtube) and can be buggy, but for the most part works. 
For hardware decoding on Intel I reccomend you install the VA-API driver:
`hardware.graphics.extraPackages = [ pkgs.intel-vaapi-driver ];`.

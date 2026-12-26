# Records demo.gif, which the READMEs show. Needs VHS 2
# (https://github.com/charmbracelet/vhs), Node.js, Vim, Perl, and a free port 8080.
# Run from the root of the repository:
#
#   cargo build --release
#   vhs docs/assets/demo.tape
#
# The test runs against a copy of examples/shop that orders 0 items, which the
# server rejects.

Output docs/assets/demo.gif

Require node
Require vim
Require perl

Set Shell bash
Set Theme "tokyonight"
Set WindowBar Colorful
Set FontSize 16
Set Padding 16
Set Columns 120
Set Rows 34
Set Framerate 25
Set TypingSpeed 60ms
# Start with the dashboard, for viewers that only show the first frame.
Set LoopOffset 46%

Hide
Type@1ms `export PATH="$PWD/target/release:$PATH" EDITOR="vim --clean" VISUAL=`
Enter
Type@1ms `demo=$(mktemp -d) && cp -R examples/shop/. "$demo" && cd "$demo"`
Enter
Type@1ms `sed 's/"qty": 1/"qty": 0/' "$OLDPWD/examples/shop/orders/create.yml" > orders/create.yml`
Enter
# Stops after a minute, even if the recording fails.
Type@1ms `perl -e "alarm 60; exec @ARGV" node server.mjs &`
Enter
Wait+Screen /Demo shop on/
Type@1ms "clear"
Enter
Sleep 500ms
Show

# Watch the test for a while.
Sleep 500ms
Type "brunt load --scenario checkout"
Sleep 500ms
Enter
Wait+Screen@30s /Measuring 11s/

# See why requests fail.
Enter
Wait+Screen /Status 422/
Sleep 3s

# Fix the request, and send it again.
Type "e"
Wait+Screen /assertions:/
Sleep 1s
Type@150ms "/0}"
Enter
Sleep 700ms
Type@150ms "r1"
Sleep 700ms
Type@150ms ":wq"
Enter
Wait+Screen /OK in/
Sleep 4s

Hide
Type "q"
Sleep 1s
Type@1ms "kill %1"
Enter
Sleep 500ms

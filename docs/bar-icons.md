# Pictures for the icons of the bar

How to make a set of pictures for one item of the bar so that sky-panel takes it. Written for a person and for a program that draws or
adapts pictures. The panel decides by what the set says about itself; it guesses nothing from the pictures.

## Where a set lies

```
~/.local/share/sky-panel/bar/<item>/<name>/icon.json
~/.local/share/sky-panel/bar/<item>/<name>/*.png
```

- `<item>` is one of `apple`, `battery`, `wifi`, `cpu`, `memory`, `gpu`, `audio`, `layout`, `power`. A set is made for one item: each of them has
  states of its own, so a set of the sound is refused in the folder of the memory.
- `<name>` is made of `a-z`, `A-Z`, `0-9`, `-`, `_`. A set with the name of a built-in one (`art/bar` of this repository) stands in its place.
- `$XDG_DATA_HOME` moves `~/.local/share` as usual.

The set is then offered in the settings window (page «Icons», «Change…») under your own sets, or chosen with
`sky-panel set set item.<item>.picture=<name>`. A set that breaks a rule is listed there too, with what is wrong; it is never worn.

## Check it

```
sky-panel icons check <folder>   # one set: every rule it breaks, in one go; exit code 0 = it is taken
sky-panel icons check            # all your sets
sky-panel icons                  # what there is, built in and your own
sky-panel icons rules [<item>]   # the table below, from the program you have
```

## icon.json

```json
{
  "for": "battery",
  "name": {"en": "Healer", "ru": "Лекарь", "ua": "Лікар"},
  "how": "fill",
  "height": 52,
  "animate": {"charging": {"frames": 6, "ms": 120}}
}
```

| field | needed | meaning |
|---|---|---|
| `for` | yes | the item, the same word as the folder it lies in |
| `how` | yes | what the pictures are; each item has its own looks (table below) |
| `name` | | the name in the settings window by language (`en`, `ru`, `ua`); without it the name of the folder |
| `height` | | the height on the bar, 8 to 60; 60 is the whole bar, 44 the drawn icons (the default). The width follows from the picture |
| `order` | | its place in the list, a whole number; the smallest stands first |
| `animate` | | the states that move, see below |
| `number` | | `battery`: `"inside"` = the percent stands in the picture, not beside it |
| `bolt_height` | | `battery`: the height of `bolt.png`; without it the height of the set |
| `cable_number` | | `wifi`: where the middle of the ping's number stands on `cable`, `[x, y]` as parts of its width and height; without it no number is written there. The number has the letters and the size of the ping item (two digits are up to 66 % of the picture's width) |
| `letters` | | `layout`: `true` = the code of the language is written over the picture |
| `halves` | | `gpu`: `false` = with two cards the picture is not cut into two halves and shows the busier one |

Any other field is refused.

## Pictures

- PNG with transparency. A side is at most 2048 px; three to five times the size on the bar is enough.
- A state is a file with its name: `full.png`, `mute.png`. A `.png` with any other name is refused, so that a misspelt one is not lost.
- Pictures that stand in one place have one size: all levels, `full`, `empty`, `charging`, `mute`; `mic`, `mic-mute`, `mic-live`;
  `cable`, `cable-gem`, `cable-down`; the frames
  of one state. Draw a character in the middle of the canvas, not in the middle of its shadow.

## Movement

A state moves only if `animate` names it: `"animate": {"<state>": {"frames": 8, "ms": 80}}`. Its pictures are then `<state>-1.png` ...
`<state>-8.png` and there is no `<state>.png`.

- `frames`: 2 to 32. `ms`: how long one frame stands, 40 to 2000 (80 without it). After the last frame comes the first.
- A state moves as long as it lasts: `lit` while the pointer is over the button, `charging` while the battery is on the charger,
  `mic-live` while a program records, `cable-down` while the internet does not answer. It begins at its first frame each time.
- The main picture `full` moves while the pointer is over the item. `"when": "always"` lets it move all the time; the bar is then drawn
  again for every frame, which costs battery.
- Which states can move is in the table. The levels of `steps` and `tiers` cannot.

## What each item can show

The output of `sky-panel icons rules` (a test holds this copy against the program):

```
apple
  "how": "button" - a button: at rest and under the pointer
    rest      needed            at rest
    lit       can move          under the pointer (without it: `rest`)
    preview                     what the settings window shows (without it: the main picture)
battery
  "how": "fill" - the picture is seen up to the level, over the empty one
    full      needed, can move  the whole picture
    empty                       what is seen above the level (without it: `full`, dark and grey)
    charging  can move          on the charger, in the place of the level
    bolt                        in the place of the drawn bolt: it fills while the battery charges (not together with `charging`)
    preview                     what the settings window shows (without it: the main picture)
  "how": "bands" - a grey picture, painted in the four colours of a load, a quarter of the height each
    full      needed, can move  the whole picture, grey
    charging  can move          on the charger, in the place of the level
    bolt                        in the place of the drawn bolt: it fills while the battery charges (not together with `charging`)
    preview                     what the settings window shows (without it: the main picture)
  "how": "steps" - a picture for each level: 1.png (lowest), 2.png, ... (2 to 16)
    charging  can move          on the charger, in the place of the level
    bolt                        in the place of the drawn bolt: it fills while the battery charges (not together with `charging`)
    preview                     what the settings window shows (without it: the main picture)
  "how": "tiers" - one picture in other colours: 1.png (lowest level), 2.png, ... (2 to 16), seen up to the level
    charging  can move          on the charger, in the place of the level
    bolt                        in the place of the drawn bolt: it fills while the battery charges (not together with `charging`)
    preview                     what the settings window shows (without it: the main picture)
wifi
  "how": "fill" - the picture is seen up to the level, over the empty one
    full      needed, can move  the whole picture
    empty                       what is seen above the level (without it: `full`, dark and grey)
    cable                       the wired connection is in use, as high as the set and as wide as it is (without it: the drawn cable)
    cable-gem                   the part of `cable` that tells the ping: grey, painted in the colour of a slow or a bad ping over `cable` (needs `cable`)
    cable-down can move          the cable is in and the internet does not answer (needs `cable`; without it: `cable`, dark and grey)
    preview                     what the settings window shows (without it: the main picture)
  "how": "bands" - a grey picture, painted in the four colours of a load, a quarter of the height each
    full      needed, can move  the whole picture, grey
    cable                       the wired connection is in use, as high as the set and as wide as it is (without it: the drawn cable)
    cable-gem                   the part of `cable` that tells the ping: grey, painted in the colour of a slow or a bad ping over `cable` (needs `cable`)
    cable-down can move          the cable is in and the internet does not answer (needs `cable`; without it: `cable`, dark and grey)
    preview                     what the settings window shows (without it: the main picture)
  "how": "steps" - a picture for each level: 1.png (lowest), 2.png, ... (2 to 16)
    cable                       the wired connection is in use, as high as the set and as wide as it is (without it: the drawn cable)
    cable-gem                   the part of `cable` that tells the ping: grey, painted in the colour of a slow or a bad ping over `cable` (needs `cable`)
    cable-down can move          the cable is in and the internet does not answer (needs `cable`; without it: `cable`, dark and grey)
    preview                     what the settings window shows (without it: the main picture)
  "how": "tiers" - one picture in other colours: 1.png (lowest level), 2.png, ... (2 to 16), seen up to the level
    cable                       the wired connection is in use, as high as the set and as wide as it is (without it: the drawn cable)
    cable-gem                   the part of `cable` that tells the ping: grey, painted in the colour of a slow or a bad ping over `cable` (needs `cable`)
    cable-down can move          the cable is in and the internet does not answer (needs `cable`; without it: `cable`, dark and grey)
    preview                     what the settings window shows (without it: the main picture)
cpu
  "how": "fill" - the picture is seen up to the level, over the empty one
    full      needed, can move  the whole picture
    empty                       what is seen above the level (without it: `full`, dark and grey)
    preview                     what the settings window shows (without it: the main picture)
  "how": "bands" - a grey picture, painted in the four colours of a load, a quarter of the height each
    full      needed, can move  the whole picture, grey
    preview                     what the settings window shows (without it: the main picture)
  "how": "steps" - a picture for each level: 1.png (lowest), 2.png, ... (2 to 16)
    preview                     what the settings window shows (without it: the main picture)
  "how": "tiers" - one picture in other colours: 1.png (lowest level), 2.png, ... (2 to 16), seen up to the level
    preview                     what the settings window shows (without it: the main picture)
memory
  "how": "fill" - the picture is seen up to the level, over the empty one
    full      needed, can move  the whole picture
    empty                       what is seen above the level (without it: `full`, dark and grey)
    preview                     what the settings window shows (without it: the main picture)
  "how": "bands" - a grey picture, painted in the four colours of a load, a quarter of the height each
    full      needed, can move  the whole picture, grey
    preview                     what the settings window shows (without it: the main picture)
  "how": "steps" - a picture for each level: 1.png (lowest), 2.png, ... (2 to 16)
    preview                     what the settings window shows (without it: the main picture)
  "how": "tiers" - one picture in other colours: 1.png (lowest level), 2.png, ... (2 to 16), seen up to the level
    preview                     what the settings window shows (without it: the main picture)
gpu
  "how": "fill" - the picture is seen up to the level, over the empty one
    full      needed, can move  the whole picture
    empty                       what is seen above the level (without it: `full`, dark and grey)
    preview                     what the settings window shows (without it: the main picture)
  "how": "bands" - a grey picture, painted in the four colours of a load, a quarter of the height each
    full      needed, can move  the whole picture, grey
    preview                     what the settings window shows (without it: the main picture)
  "how": "steps" - a picture for each level: 1.png (lowest), 2.png, ... (2 to 16)
    preview                     what the settings window shows (without it: the main picture)
  "how": "tiers" - one picture in other colours: 1.png (lowest level), 2.png, ... (2 to 16), seen up to the level
    preview                     what the settings window shows (without it: the main picture)
  "how": "mask" - a silhouette, painted like the drawn picture
    full      needed            the silhouette
    preview                     what the settings window shows (without it: the main picture)
audio
  "how": "fill" - the picture is seen up to the level, over the empty one
    full      needed, can move  the whole picture
    empty                       what is seen above the level (without it: `full`, dark and grey)
    mute                        the sound is off (without it: a red mark over the picture)
    mic                         the microphone is on (without it: the drawn microphone)
    mic-mute                    the microphone is off (needed with `mic`)
    mic-live  can move          a program records now (without it: `mic` in red)
    preview                     what the settings window shows (without it: the main picture)
  "how": "bands" - a grey picture, painted in the four colours of a load, a quarter of the height each
    full      needed, can move  the whole picture, grey
    mute                        the sound is off (without it: a red mark over the picture)
    mic                         the microphone is on (without it: the drawn microphone)
    mic-mute                    the microphone is off (needed with `mic`)
    mic-live  can move          a program records now (without it: `mic` in red)
    preview                     what the settings window shows (without it: the main picture)
  "how": "steps" - a picture for each level: 1.png (lowest), 2.png, ... (2 to 16)
    mute                        the sound is off (without it: a red mark over the picture)
    mic                         the microphone is on (without it: the drawn microphone)
    mic-mute                    the microphone is off (needed with `mic`)
    mic-live  can move          a program records now (without it: `mic` in red)
    preview                     what the settings window shows (without it: the main picture)
  "how": "tiers" - one picture in other colours: 1.png (lowest level), 2.png, ... (2 to 16), seen up to the level
    mute                        the sound is off (without it: a red mark over the picture)
    mic                         the microphone is on (without it: the drawn microphone)
    mic-mute                    the microphone is off (needed with `mic`)
    mic-live  can move          a program records now (without it: `mic` in red)
    preview                     what the settings window shows (without it: the main picture)
layout
  "how": "glass" - a grey pane behind the letters, painted in the colour of the language
    window    needed            the pane, grey
    preview                     what the settings window shows (without it: the main picture)
  "how": "codes" - a picture for each language
    EN        needed            English
    RU        needed            Russian
    UA        needed            Ukrainian
    preview                     what the settings window shows (without it: the main picture)
power
  "how": "button" - a button: at rest and under the pointer
    rest      needed            at rest
    lit       needed, can move  under the pointer
    preview                     what the settings window shows (without it: the main picture)
```

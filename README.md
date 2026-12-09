# Arnis-DK

Generate real-world locations in Denmark as Minecraft worlds, with buildings
enriched by official Danish geodata. Arnis-DK builds on
[Arnis](https://github.com/louis-e/arnis) 3.5.0 and its development branch up to
5 December 2026, which provides terrain, roads, vegetation and world generation. Terrain uses Mapterhorn; the Danish data
integration focuses on buildings and addresses.

## What it adds

| Data source | Used for |
| --- | --- |
| **GeoDanmark** | Building footprints, including courtyards and complex outlines; hedges and scrub |
| **BBR** | Building use, floor counts, wall and roof materials |
| **DAR** | Addresses |
| **Danish height model** | How tall buildings and their roofs stand; telling living hedges apart from fences; which walls an oblique photo sees |
| **Skråfoto** (oblique aerial photos) | Facade and roof colours |

- Adds missing building footprints and fills gaps in existing building data.
- Splits a city block drawn as one OpenStreetMap outline into the GeoDanmark houses inside it, so an old-town street gets its separate houses instead of one flat building.
- Gives those houses, and other register houses of up to 200 m², a calm front: material, windows, doors and roof, without the shutters, bays, bands and cornices Arnis hangs on every house, which a narrow front has no room for. The houses of one block are built alike, and a tiled one gets a pitched roof.
- Keeps a pitched roof clear of its wall. The registers name a roof's covering and not its colour, so over a brick wall a tiled roof takes a tile shade that is not laid in brick; a measured roof colour yields the same way, and a colour mapped in OpenStreetMap stands.
- Lays no tile on a flat roof: where the register calls a roof that is measured or mapped flat tiled or thatched, it takes the colour measured on it, else Arnis' plain flat roof. A block of shops at Nytorv in Slagelse stood with a terracotta lid over its grey roofs.
- Colours facades and roofs from the [Danish oblique aerial photos](danish_data/README.md#facade-colours-from-oblique-photos): each building in the one wall colour the photos see, once the sun on the wall, the shade and the flight's exposure are evened out, and roofs from the straight-down photo. A brick wall stays brick: the colour only tells red brick from yellow brick and from paint.
- Builds each building as tall as it stands: its walls to the eaves GeoDanmark surveys at the corners of the roof, its roof to the top the height model shows, and flat where the model shows no rise. The storeys the register counts are laid into the measured walls, and eaves too low to hold them are not believed. Arnis alone counts storeys and gives the ground floor two more blocks, which left Danish houses two to three metres too tall. See [Measured heights](danish_data/README.md#measured-heights).
- Builds a narrow roofed strip that leans on a house as a canopy on posts, not as a house: the awning over a café's tables, the lean-to over the bicycles. GeoDanmark draws them as buildings and the register does not know them. See [Canopies](danish_data/README.md#canopies).
- Gives a building a shopfront where a shop, café or the like is mapped inside it at street level: OSM maps them as points, and the Danish register's houses, which carry no shop tag, stood with plain windows under a shop's name. A register house without one gets no shopfront by chance.
- Takes away the loose teeth of a roof's edge: the eave runs a block out of the walls, and on a wall drawn in steps it left a slab or a stair hanging past every step, with nothing under it.
- Builds a low house (one storey under a pitched roof) with its measured walls and a flat roof, as plain Arnis builds most houses: its roof, as tall as its walls, read as a roof with a house under it.
- Builds a building of two heights, a row of shops with flats over part of it, at the height most of it has, and the other height, where it makes a block, as a part of its own: the street fronts of Ryesgade in Aarhus and a block of four storeys in the corner of Rådhuspladsen in Slagelse stood at the height of the low back buildings drawn in their outlines, three to six metres.
- Builds a taller or a much lower block that the register draws inside a building as a part of its own, at its own height: the front of four storeys under a mansard on Nytorv in Slagelse stands over the flat hall of shops behind it, where it stood at the hall's height, and Slagelse town hall's low wing onto Rådhuspladsen no longer stands 15 m tall. The building's outline steps aside for it, as a church's does for its tower. See [Measured heights](danish_data/README.md#measured-heights).
- Lets a wall colour mapped in OpenStreetMap stand: the register calls a plastered house brick, and Thorvaldsens Museum in Copenhagen, mapped ochre, stood in red brick.
- Keeps a roof no steeper than it is wide, and the ridge of a house three times as long as it is wide along its length: a narrow house cut out of a block turned its ridge toward the street, and both long walls became stepped gables eight blocks tall.
- Gives churches their towers: where the corners GeoDanmark surveys on a church's roof stand high above the rest, that part is built as a bell tower of its own, as tall as the height model shows, with a spire or a saddle roof, in the church's walls; the church's outline steps aside for it, so the nave's roof ends at the tower.
- Sets no dark backdrop behind a shop window: Arnis stands one three blocks in behind each column of display glass, and between a shopfront's doors and piers it was a row of loose dark pillars with the empty shop beside them. The window shows the room.
- Keeps the street clear: a rising bollard, which lies sunk in the road until it is raised, is not built as a post, and a bench drawn on the carriageway or in its gutter moves up to four blocks to stand clear of it, turning to fit a narrow pavement.
- Builds a small public toilet as a grey kiosk with a door on the side nearest the street. Its round outline of a few metres had no wall long enough for Arnis' door, and it stood as a shut red box.
- Keeps shop name plates apart: a plate needs two clear columns to the next one on its wall, on its own row and the rows beside it, and slides along the wall to find them. Where many shops share one wall, as the stalls of a food hall do, the wall carries a row of plates and not a heap, and the plates it has no room for are not hung.
- Leaves out the sign frames that cannot hang: one whose wall was cut away for a doorway or a shop window after it was hung, one with a block in its own cell, one on a street lamp's lantern. In the game they fall off as the world loads and lie in the street as items. A sign of several tiles goes whole.
- Adds full addresses on ordinary Minecraft signs.
- Finishes every doorway Arnis places: jambs and a lintel where one could walk round the door in a wall that runs askew, garage and shed doors facing out of their wall, a door shut in by one block opened, and a door behind a door taken away. No door is set in the column beside a gateway, where the gateway's side wall stands behind it.
- Closes the holes beside window glass in walls that run askew. Arnis sets glass a block behind the wall face, and at a step of such a wall the opening before the pane stood open into the room at its side. Such a pane is put back into the wall.
- Draws a sign whose image is the same everywhere (street names, speed limits, stop signs) once for a whole One World, not once for every area generated.
- Keeps downloaded Danish data in a [local store](danish_data/README.md#local-store) of 3 × 3 km tiles that later worlds reuse.
- Reduces generated trees in urban areas while preserving forest density.
- Grows real garden hedges and scrub where GeoDanmark and the height model show them: never inside buildings or on paving, each hedge in a one-block strip of lawn.
- Builds wind turbines at their real size from OpenStreetMap (hub height, rotor diameter, tip height; typical Danish size when untagged), shrunk only where they would reach the build height.
- Renders agricultural fields as grass with sparse short grass, small flower patches and occasional low shrubs, without generated crops, hay bales or tractors; mapped roads, waterways and hedges remain. This is `--fields grass`, the default here; Arnis' own crop fields are still there with `--fields classic`, `smallholding`, `patchwork` or `prairie`.
- Keeps worlds fair for [survival servers](#survival-servers): no valuable blocks, vanilla ore amounts and the normal build height for Geyser players.
- Builds statues, traffic signals, fire hydrants and level crossings of blocks, where Arnis on Java draws them with display entities. A display entity has no hitbox, so a player could not break one standing where they want to build; `--display-entities` brings them back.
- Supports Arnis features such as terrain, caves and road signs.
- Keeps coastal water and mapped bridges when skipping open sea: a 2,000-metre coastal buffer and 2,000 metres on each side of bridges.
- Seals the finished Meld world’s underground void edge with two layers of bedrock, without walls between generated cells.
- Places new Meld worlds in a fixed [UTM coordinate frame](#coordinates), so every place in Denmark has the same block coordinates in every world.

Doors are placed by Arnis' own rules, not from Danish data; exact doors and building
heights are not guaranteed.

Landscape changes apply to newly generated areas; existing worlds need regeneration
to adopt them.

## Getting started

You need Rust and Python 3.12+. Live Danish data downloads require your own
Datafordeler API key; downloaded register extracts can also be imported. An
optional Dataforsyningen token lets the hedge check use the Danish height model; the
facade colours need it for the oblique photos.

1. Install the Python dependencies from `danish_data/requirements.txt`.
2. Use `danish_data/fetch.py` to prepare a building supplement for your area,
   or `danish_data/prepare.py` to import existing extracts.
3. Generate the world with the supplement:

```sh
cargo run --release --locked --no-default-features -- --bbox "55.670,12.560,55.675,12.570" --danish-buildings .local/data/buildings.json --output-dir .local/worlds/example --caves
```

The supplement must cover the selected area. Keep API keys and downloaded data
under the Git-ignored `.local/` directory. See the
[Danish data setup guide](danish_data/README.md) for authentication and input formats.

## Large areas

The experimental [Meld CLI integration](danish_data/MELD.md) divides large areas
into smaller jobs and generates them sequentially into one Java world using
Arnis One World. Interrupted jobs can be resumed. Meld is installed separately;
this integration uses its grid planner, not its parallel GUI workflow. New jobs
use the normal build height; see [survival servers](#survival-servers).

An optional [land mask](danish_data/OCEAN.md) skips open-sea cells, leaving void
between land areas. Country-border restrictions require a suitable selection;
the ocean filter alone does not exclude neighbouring countries.

## Coordinates

New Meld jobs use a fixed frame on UTM zone 32 (EPSG:25832): X = easting −
600,000 and Z = 6,200,000 − northing, one block per metre. (0, 0) lies near Samsø
and north is −Z. Any Danish address or survey coordinate converts to block
coordinates with that formula, and cells of whole region files tile Denmark
without gaps or overlaps.

- **Scale.** UTM keeps a metre within 0.1 % of a block across Denmark. The
  earlier Web Mercator frame was exact only at its origin; with the origin in
  Slagelse, Skagen came out 6 % too large.
- **North.** In-game north is grid north, which turns against true north from
  0° in western Jutland to about 3° in Copenhagen and 5° on Bornholm.
- **Existing worlds.** A One World keeps the frame it was created with and is
  never converted. Plan with `--frame meld` for the earlier Web Mercator grid.
- **Older builds.** A UTM world is saved with its own manifest version (100), which
  stock Arnis refuses instead of reading the world as Web Mercator. Worlds from
  Arnis-DK builds on Arnis 3.3 (version 4) still open and are saved as 100 from then
  on, so those older builds can no longer extend them.
- **Not for UTM worlds.** Arnis' live mode and jobs built in pieces (`--unit-regions`)
  lay their work out in Web Mercator and refuse a UTM world; use Meld for large areas.
- **CLI.** `--one-world --projection utm32` creates such a world;
  `--block-rect min_x,min_z,max_x,max_z` adds an exact block rectangle to it.

## Survival servers

Arnis-DK worlds are meant to be played on, including on servers with an economy.

- **Normal build height.** New Meld jobs use Y -64 to 319 with sea level at Y 63,
  instead of Arnis One World's extended height (-2032 to 2031). Bedrock players
  joining through Geyser can then see the world, and animals spawn as often as in
  an ordinary world. At scale 1 this holds land from about -109 m to 240 m, which
  covers Denmark. Plan with `--world-height earth` for the extended height; a job
  always keeps the height its world was created with.
- **No valuable blocks.** Iron, gold, netherite, redstone, coal, lapis and copper blocks,
  anvils, hoppers and sponges are saved as cheap look-alikes such as concrete,
  terracotta, granite and nether wood. Stairs, slabs and doors keep their shape. Players
  therefore cannot mine generated masts, bridges or facades for resources.
- **Vanilla ore amounts.** Cave ores match an ordinary world, about 18 diamond ore
  blocks per chunk instead of about 50 before.
- **No loot.** Interiors with filled chests are off unless `--interior` is given;
  leave it off for survival maps.

These rules apply to newly generated areas. Existing worlds keep their blocks,
ores and build height.

## Documentation and credits

- [Arnis usage and build instructions](README.upstream.md)
- [Danish data integration](danish_data/README.md)
- [Large-area generation with Meld](danish_data/MELD.md)
- [Ocean filtering](danish_data/OCEAN.md)

Arnis-DK retains Arnis' [Apache-2.0 license](LICENSE) and [notices](NOTICE).
Geodata remains subject to its source terms; preserve the source attribution
included in prepared building supplements.

---
name: forma-reference-images
description: Use when a Forma model of a vehicle, character, creature or object is built from pictures - writing an image-generator prompt for orthographic or corner reference views, deciding what pose, size or scale to state, checking a reference set before modelling, choosing which view to believe when views disagree, or reviewing a model against its references when it scores well but still looks wrong (wrong crew scale, heavy panel lines, a detail of the wrong shape).
---

# Reference images for a Forma model

## The rule

A reference set is a measuring instrument, and an image generator does not measure. It draws
pictures that look right. So: prompt for pictures that can be checked, check them with
`forma-ref` before modelling, and compare the model with them feature by feature afterwards.
A good silhouette score proves the outline only.

This file is a working record. When a session finds something new about prompting, checking or
reviewing, add it under "Findings" with the date and the evidence, and change the steps above it
if the finding changes them.

## 1. What to ask the generator for

State these in the prompt. Each one exists because its absence cost a rebuild.

| Ask for | Why |
|---|---|
| **One bounding box for the whole set, in real units**: length x width x height, e.g. "25 m long, 16.8 m wide, 6.5 m tall". Never a size per picture. | Each view shows two of the three numbers. One box gives every picture a target to be checked against. A size per picture is three independent guesses, and they drift apart. |
| **Per view, the two numbers it shows and its outline ratio**: "side view: 25 m x 6.5 m, 3.8 times as wide as tall". | The generator will not obey it exactly, but you can measure how far it missed. |
| **Something of known human size**, visible in the views: a seat, a door, a ladder, a standing figure beside the subject. "Crew seats 0.45 m wide with backs 0.9 m tall, two abreast" (a width for front and top views, a height for side views). | Proportions do not fix scale. Without it the modeller fills the cabin with seats that fit the space, which implies giants. |
| **Orthographic projection, in plain words**: no perspective, far parts as large as near parts, parallel edges parallel, camera level. | "Orthographic" alone is often ignored. |
| **View names with the direction spelled out**: "left = the subject's own left side, nose pointing to the left of the picture". | Left and right are swapped more often than not. Forma's convention: front faces -Y, Z up, left is the model's own left (+X), nose at the top of top and bottom views. |
| **One picture per view, square, subject filling about 80%, same framing in every picture.** | `forma-ref` reads one picture per view. Detail is read off close crops: at 110 px per unit a panel line is one pixel. |
| **Pure white background, flat even light, no ground shadow, no text, no border.** | The outline is found by difference from the background. Shadows and labels become part of the subject. |
| **The same design in every view: same parts in the same places, nothing added, removed or restyled.** | Views are generated separately and each one improvises. |
| **A three-quarter concept view, kept with the set.** | It is the only picture that shows how surfaces meet between the outlines (facets, how a scoop sits under a brow). The six axis views cannot. |

Choosing the box when there is only a concept: find something human-sized in it (a seat, a
canopy, a door), give it its real size, and scale the rest from that. A stated size that turns
out wrong is one rescale; an unstated one is a rebuild.

The six views and their file names: `front`, `back`, `left`, `right`, `top`, `bottom` (`.png`).
Direction wording per view: front - nose toward the viewer; back - nose away; left - the
subject's own left side, nose to the left of the picture; right - its own right side, nose to
the right; top and bottom - nose at the top of the picture.

Example, a side view (send the concept and any views already accepted as input pictures):

> Draw the LEFT side view of the vehicle in the attached pictures. Left means the vehicle's own
> left side, with its nose pointing to the left of the picture. Orthographic projection: no
> perspective at all, far parts drawn as large as near parts, parallel edges stay parallel,
> camera level and square to the side. The whole vehicle is 25 m long, 16.8 m wide and 6.5 m
> tall; this view shows 25 m x 6.5 m, so its outline is 3.8 times as wide as tall. The crew
> seats are 0.45 m wide with backs 0.9 m tall, two abreast in two rows, visible through the
> glass. The same design in every detail: same parts in the same places, nothing added, removed
> or restyled. One square picture, the vehicle centred and filling about 80% of it. Pure white
> background, flat even light, no ground shadow, no text, no border.

For another view, change the view name and direction, the two box numbers and the ratio, and
the input pictures. Generators that take input pictures cap how many (the Codex CLI image tool
takes five): send the views that show the faces the new view needs.

**Do not ask a generator for measured corner views.** See "What does not work".

### The subject's pose and scale, by class

The pose in the references becomes the model's rest pose, and the rest pose is what the rig
binds to (`workflow/README.md`). Ask for the pose the subject will be rigged in, not the most
dramatic one.

| Subject | Ask for this pose | Scale from |
|---|---|---|
| Character | A-pose: standing straight, arms 30-45 degrees out from the body, legs a little apart, hands open, face forward, mouth closed | Total height ("1.75 m tall, top of head to soles") |
| Creature | Standing on all legs at rest, legs straight down and apart so none touch, tail out behind, head level, mouth closed | Shoulder height and nose-to-tail length |
| Vehicle | At rest and closed: doors, canopy and hatches shut, wheels straight, gear down if it has gear | Overall box plus a crew seat or door (section 1) |
| Object | Closed and at rest: lids shut, drawers in, arms folded | Overall box plus a hand or a known object beside it |

Anything that opens (a canopy, door, lid, mouth) also needs a reference of its inside: ask
for one extra picture with it open, same projection and size. A model built from closed
views only has nothing to show when the rig opens it.

## 2. Check the set before modelling

`forma-ref` is built with `cargo build --release -p forma-build` (`target/release/forma-ref`).
`REFS` is a folder holding the six pictures, or a `refs.json` beside them:

```json
{ "longest": 10,
  "views": { "front": "front.png", "left": "left.png", "top": "top.png",
             "corner": { "image": "corner.png", "yaw": 45, "pitch": 0 } } }
```

`longest` is the model-space length of the subject's longest side. A view with `yaw` and
`pitch` is an angled one (yaw 0 looks from the front, 90 from the model's right).

```bash
forma-ref measure REFS
forma-ref regions REFS --outlines # paint, dark and glass areas in model coordinates
forma-ref grid REFS --out DIR     # each picture ruled in model coordinates
forma-ref hull REFS --out hull.forma
```

Read `measure` in this order:

1. `size (N = longest): x= y= z=` - compare the ratios with the box you declared. `refs.json`
   takes one number today (`"longest"`), so this comparison is yours to make.
2. `stretch w,h` per view - how far that picture is from the solved box. Over about 3% the
   picture is the wrong shape, not just the wrong size.
3. `pair ... overlap` - opposite views should mirror each other. A consistent left/right pair
   measured 0.99 mirrored against 0.61 unmirrored; pairs that showed different shapes measured
   0.81-0.83 either way (for a symmetric subject the two numbers are equal, so read the level).
4. `WARN: <view>: shows the subject at ..., but the <other> view leaves no room for it` - a
   contradiction located in model coordinates. Decide which view is wrong before modelling there.

Regenerate a view that fails, naming the failed check in the new prompt. If you keep a flawed
view, write down which of its regions you are ignoring.

## 3. Which view to believe

- For where something is: the view that looks at it **face on**. A side window's position along
  the hull comes from the side view; the front view only confirms it exists.
- For a profile: the view whose **outline** is that profile.
- When two views disagree on a height or width by a few percent, both may be internally
  consistent. Take a value between them, say so in a comment, and do not chase the difference.
- For how surfaces meet between outlines: the concept view. If there is none, the shape is a
  guess; mark it as one.
- A picture you generated from the model's own render is not a reference. Its outline is the
  model's outline and it carries the model's mistakes back in.

## 4. Review the model against the set

`forma-ref compare REFS model.forma --out DIR` scores outlines. Then do these, which the score
does not cover:

1. **Stations.** Sample the outline every 0.25 units: roof height along the length, width up the
   height, in reference and model. Fix any station more than about 0.03 of the longest side out.
   Heights in a picture are measured from the lowest thing in it, whatever that is (a skid, a
   fitting under the belly). If the model's lowest point is a different part, shift before
   comparing.
2. **Each feature, close up.** For every opening, window, intake, door and fitting: crop it
   from every view that shows it at 5-6x, render the model at the same framing
   (`forma render --camera ortho --target x,y,z --ortho-scale S`), and put the two together.
   Compare the outline of the feature, what is inside it, and what it sits in (a vertical face,
   an undercut chin). A slot where the reference has a hooded scoop passes every outline score.
3. **Interior scale.** Measure crew-sized things through the glass in the references and size
   the model's from that. Compare each interior part's bbox with its enclosure in the build
   output; nothing may pass through the glass.
4. **Line weight.** Measure the reference's panel lines: width in pixels over px per unit, and
   how dark they are against the hull beside them. Match width times darkness, not just width.
5. **Close up, lit.** Look at the exported GLB in a real viewer at the distance a player would,
   and run `workflow/lit_review.py model.glb DIR --gpu` for six path-traced studio views on one
   sheet. Flat renders hide what pokes through and what is too dark.
6. **In motion.** When the model is rigged, play every clip in the viewer and look at the
   poses furthest from rest: open hatches, bent knees. Interiors and joints show there first.

Report what was measured and what is still a guess, separately.

## What does not work

- **Corner views from an image generator as measured drawings.** Four 45 degree views generated
  from five axis views: `forma-ref hull` rejected all four (they cut away material the front
  view shows, or lay 3-4% outside what the other views allow); best outline overlap with the
  model at any yaw was 0.75-0.86 against 0.92-0.97 for the axis views; perspective and redrawn
  proportions. Use them to see how a corner might look, never to carve or texture.
- **Putting sizes in the prompt and trusting the result.** The numbers make the picture
  checkable. They do not make it right.
- **Trusting the overall score.** A model at 0.96 on the side view had its roof 0.05-0.10 too
  high, seats twice the reference size standing through the canopy, and a nose intake of the
  wrong kind.

## Findings

Add new entries at the top. Give the date, what was seen, the number, and what changed above.

- **2026-12-06, open interiors.** The vehicle's canopy, hinged and opened 32 degrees, showed a
  flat dark floor with two seats: the cockpit had been modelled only as far as the closed glass
  showed it. Added the open-state reference and review step 6.
- **2026-12-06, one workflow for every subject.** A humanoid (walk), a quadruped (trot), a
  vehicle hatch and a hinge were each built in Forma, rigged in BoneDry and checked in the
  viewer. Rigid hinges worked in Forma's frame; procedural walking needed the subject turned
  to face +X for BoneDry and turned back (`workflow/glb_yaw.py`). Added the pose-by-class table.
- **2026-12-06, lit review.** Jolteon path-traced studio views (GPU, 128 spp, about 0.15 s a
  view on an RTX 4090) passed its strict exposure and noise checks on all four test subjects
  once only the largest part was marked as the hero. Added to review step 5.

- **2026-12-06, feature shape.** A nose intake modelled as a slot in a vertical face; the
  reference had a six-sided scoop as wide as the nose tip, cut into a chin that recedes under a
  brow, with a cross bar. Found only by a 6x crop of the front view beside the same render, and
  the side view's leading edge sampled every 0.05 in height. The concept view confirmed the
  brow. Added review step 2 and the concept-view row.
- **2026-12-06, views disagree on heights.** Front view put the brow at 0.53, side view at 0.60
  (longest side 10). Both views were internally consistent. Took 0.565. Added the "take a value
  between" rule.
- **2026-12-06, crew scale.** Seats 0.34 wide with headrests 0.10 above the canopy roof; the
  seats seen through the reference glass were 0.17 wide, two abreast, in two rows. That also
  fixed the real size: 0.17 units for a 0.45 m seat back makes the subject about 25 m long.
  Added the known-size row and review step 3.
- **2026-12-06, line weight.** Grooves 0.015 wide over a near-black layer were about four times
  the reference's line weight (width times darkness). 0.008 wide over a layer at 0.64 of the
  hull colour matched. Added review step 4.
- **2026-12-06, one view off.** A top view 8% narrower than the front and bottom views said;
  `measure` reported it as stretch -3.9%, +4.0%. The fuselage in that view still agreed with the
  front view once stretched to the solved box. A flawed view can be used after rescaling; its
  contradictions are listed, not guessed.
- **2026-12-06, corner views.** See "What does not work".
- **Not yet tested:** generating all views as one sheet for consistency and splitting it;
  the order to generate views in, and whether feeding accepted views back as inputs helps;
  a declared size in `refs.json`; a multi-view model that keeps the camera fixed; references
  for a character or creature (the pose table above is untested against a generator).

# Change requests from `app` (whats-my-pc-worth)

## geizhals: search candidates carry 37x40 px thumbnails

`wmpcw-provider-geizhals` fills `ProductCandidate::image_url` (and so the matched product's
picture) from the `/acs` answer, which links the smallest thumbnail `.../<hash>-t.webp`
(37x40 px; `-s.webp` is 56x60 px). In the 64 pt part card and the 96 pt details header these
are visibly blurred, at 150-200 % scaling badly so.

The CDN serves every size under the same content hash (`research/geizhals/samples/img_2392524-*`:
`-t` 37x40, `-s` 56x60, `-m` 259x280 ~12 kB, `-n`/`-l` 561x606 ~35 kB).

Request: return the `-m.webp` variant from search (same host, same hash, one string change),
or the page's `images[].u` once the product page has been fetched anyway.

Workaround in the app (no contract change needed): `images::display_url` swaps
`https://gzhls.at/pix/<h2>/<h2>/<hash>-t.webp` / `-s.webp` for `-m.webp` before asking the
engine for the picture. It can be removed once the provider returns the medium size.

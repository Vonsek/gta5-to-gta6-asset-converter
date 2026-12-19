# Replace stock assets by splicing templates

To replace a stock asset, the converter rewrites the stock resource itself (the template), replacing only its drawable's geometry and keeping its skeleton, physics, shaders and LOD distances, instead of writing a fragment from scratch. Most of a fragment beyond its drawables is not decoded, and the stock parts (grip bones, physics, distances) are what the game's code relies on.

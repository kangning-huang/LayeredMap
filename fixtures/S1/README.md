# S1 — legend classes and Mollweide GeoTIFFs

Ken's parcels and three rasters that would not open (1 Dec 2026). `FILE_FACTS.txt`
records the full 62,257-feature parcels file; `parcels_sample.gpkg` is a 66-feature
subset with every `target_v3` value (1, 2, 5) and Class 0, 1, 2, 4–15. The three
GeoTIFFs are the same study area in ESRI:54009 World Mollweide (no EPSG code):
uint32 nodata 4294967295, and float32 nodata −1. Tests must not need the full parcels
file.

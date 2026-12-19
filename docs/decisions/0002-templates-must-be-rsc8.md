# Templates must be RSC8 files

The converter reads templates only as RSC8 files, never as headerless exports. A headerless resource does not say where its virtual block ends, so any split the converter guessed could silently misread a template; the archive entry holds both sizes exactly.

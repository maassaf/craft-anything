# On macOS, closing the window keeps the app running

What changed: on macOS, the red close button no longer quits Craft Anything. The app hides and
keeps running in the Dock. A click on the Dock icon shows the window again.
Why: other Mac apps keep running when their last window closes (#2892).
How to change it back: quit with Craft Anything › Quit Craft Anything or Command-Q.
PR: #2911

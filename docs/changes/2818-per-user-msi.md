# The Windows installer can install Craft Anything for just you, without an administrator

What changed: the installer now asks who Craft Anything is for. "Only for me" (the default) needs no
administrator and installs to `%LOCALAPPDATA%\Programs\ArtCraft\Craft Anything`; "Everyone on this
computer" installs to `Program Files\ArtCraft\Craft Anything`. A silent `msiexec /qn` install is now
for the current user. An existing install keeps its folder and stays installed for everyone when you
update it, but a silent update over an install for everyone now needs `ALLUSERS=1`
(`msiexec /i craft-anything.msi ALLUSERS=1 /qn`); without it the installer stops and changes nothing.
Why: the ArtCraft launcher and people without administrator rights couldn't install it at all, and
the other ArtCraft apps already install this way.
How to change it back: choose "Everyone on this computer" in the installer, or pass `ALLUSERS=1` to
`msiexec`.
PR: #2887

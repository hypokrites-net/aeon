# This is for every account of this computer. If others sign in here, too, first
# put Aeon where only an administrator can change it, and start this command
# from there: otherwise they would run a program that you can change.
#   aeon install --to "$env:ProgramFiles\Aeon"
# In PowerShell as administrator:
sc.exe --% create Aeon type= userown start= auto binPath= "\"C:\Users\zoë m\100% $x & o'k\aeon.exe\" serve" DisplayName= "Aeon"
sc.exe --% description Aeon "The live view of AI coding agents, without a window"
sc.exe --% failure Aeon reset= 3600 actions= restart/5000/restart/60000/restart/300000
sc.exe --% failureflag Aeon 1
# Windows makes every account that signs in a service of its own from this, which
# runs as that account and ends when it signs out. Yours begins at your next
# sign-in: `aeon service status` says so.
# Without an administrator: aeon service install --sign-in

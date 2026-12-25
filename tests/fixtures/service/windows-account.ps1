# In PowerShell as administrator:
sc.exe --% create Aeon type= own start= disabled obj= "NT AUTHORITY\LocalService" binPath= "\"C:\Aeon\aeon.exe\" serve" DisplayName= "Aeon"
sc.exe --% description Aeon "The live view of AI coding agents, without a window"
sc.exe --% failure Aeon reset= 3600 actions= restart/5000/restart/60000/restart/300000
sc.exe --% failureflag Aeon 1
services.msc
# In the window that opens, in the properties of Aeon:
#  1. Log On: This account, .\zoë, and its password. You give it to Windows
#     alone: Aeon never asks for it. Until then the service has an account that
#     sees none of your agents.
#  2. General: the startup type Automatic (Delayed Start), then Apply.
#  3. Start.
# The account must not be an administrator: Windows gives a service all rights
# of its account, and with those Aeon refuses to serve.

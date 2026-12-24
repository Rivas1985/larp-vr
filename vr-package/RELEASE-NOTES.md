**LarpCity VR 0.9.340 (beta)** is a community fork of [larp-vr](https://github.com/egaliTechnology/larp-vr) **v0.9.33**. It keeps everything of v0.9.33 and rebuilds how weapons and your body work in VR. No game files are included.

### Weapons in your hands
- **Two-hand grip.** Hold the left trigger near the fore-end: the left hand takes the weapon's own support point and steers the barrel. Virtual Stock steadies the aim.
- **Manual reload.** Click the right stick to drop the magazine or open the weapon. Take a new load at your belt with the left trigger, push it in, and draw the slide if the chamber is empty.
  - **Revolvers:** all rounds together, or one by one (*Revolver Reload*).
  - **Pump shotguns:** shells one by one, and you work the pump after each shot (*Shotgun Pump*).
  - **Break-open shotguns:** lift the barrels with your left hand to close them.
- **Shots leave the barrel**, so you can aim with the iron sights. The red dot can be turned off (*Aim Dot*).
- **Recoil** in your hands, steadier with both (*Weapon Recoil*: Off, Light, Medium, Strong).
- **Finger poses** for 53 weapons.
- **Weapon calibration** (F10 > VR > Weapon Calibration): position and rotation per weapon, for each hand, saved in `weapon_calibration.ini`.
- **Weapons stay still in your hand** while you walk, and no longer stick to the view.

### Your body
- **Shoulders, elbows and forearms** hang on your chest instead of following the game's animation.
- **The torso leans and squats** under the headset, with the feet on the ground (*Body Model*).
- **Crouching for real** works with empty hands too.

### Hands
- **Knives and clubs:** hold the right trigger and swing. The game has no command to throw knives.
- **Both triggers with empty hands** make fists and no longer draw a weapon.

All options are in **F10 > VR**. To go back to the old behaviour, turn off *Manual Reload*, *Shots From Barrel* and *Weapon Recoil*, and set *Body Model* to *Old Arms*.

### Known limits
- **Only a few weapons are calibrated so far** (9, among them the Duke 556, Kozlov KZ-59, Girardi ES9, Scorpio Akulus, Fortune & Son Gorse 425 and Shrewsbury Drifter). The others may sit a little off, with a finger through the weapon. **You can adjust any weapon yourself in the mod's menu:** hold it, open **F10 > VR > Weapon Calibration**, move it until it fits your hand and choose Save. **More weapons will come calibrated in a future update.**
- The aim dot is exact at about 15 m and drifts a little at other distances.
- The **nonlinear** renderer has the same changes but has been tested less.
- Magazine and shell positions of some weapons were not checked in the headset.

### Install
1. Close the game and the launcher.
2. Extract the ZIP into a new folder, or over your installation. Keep your saves and `bindings.ini`, and your own `weapon_calibration.ini` if you already made one.
3. Open **LarpVRLauncher.exe**, choose your game folder and start VR.

PureDark's AFW plugin is not included. Use **Install-PureDark-AFW.cmd** if you want it.

### Credits
- [larp-vr (egaliTechnology)](https://github.com/egaliTechnology/larp-vr), the base mod, with [VODKA](https://github.com/skuza-oss/vodka) and [LC](https://github.com/LC/larp).
- [VI-vr-port (dariulone)](https://git.gtahub.st/dariulone/VI-vr-port) (GPL-3.0-or-later) and [cyberpunk-vr-port (dariulone)](https://github.com/dariulone/cyberpunk-vr-port) (MIT): finger poses, skeleton data, the game's ammunition, reload and firing entry points, and the body solver. The recoil and the reload physics are this fork's own.
- [Kestrel Next (niansi12580)](https://github.com/niansi12580/kestrel-next) (GPL-3.0-or-later): arm tracking groundwork.

The source is GPL-3.0, on the branches `larpcity-vr-0.9.340` and `larpcity-vr-0.9.340-nonlinear`. This fork is developed with AI assistance.

---

**Em português:** a LarpCity VR 0.9.340 parte da larp-vr v0.9.33 e traz pegada com as duas mãos, recarga manual (pistolas, rifles, revólveres e escopetas), tiros que saem do cano, recuo físico, poses de dedos para 53 armas, calibração por arma e um corpo que acompanha o headset. As opções ficam em **F10 > VR**.

**Atenção:** por enquanto, poucas armas vêm calibradas (9). Nas outras, a arma pode ficar um pouco fora do lugar na mão. Você pode ajustar qualquer uma no próprio menu do mod: segure a arma, abra **F10 > VR > Weapon Calibration**, ajuste e escolha Save. Mais armas virão calibradas em uma próxima atualização.

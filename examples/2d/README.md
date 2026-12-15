# Tiny Kite · 2D

From the repository root, run `spark examples/2d`. Fly through all three
rings in any order with **WASD** or the **arrow keys**. **R** resets the course,
even after “Clear skies!”.

Copy the folder, open `main.luau` and add `vec3(300, 180, 0)` to `course`.
Run `spark .` inside the copy. The counter, ring drawing and win condition
all use that one list. Try changing `SPEED` from 300 to 150 next.

## Воздушный змей

Из корня репозитория запустите `spark examples/2d`. Пролетите сквозь три
кольца в любом порядке с помощью **WASD** или **стрелок**. **R** начинает
полёт заново, в том числе после победы («Clear skies!»).

Скопируйте папку. В файле `main.luau` добавьте в список `course` точку
`vec3(300, 180, 0)`, затем выполните в копии `spark .`. Четвёртое кольцо
появится и на экране, и в счётчике: для победы теперь нужны все четыре.
Попробуйте уменьшить `SPEED` с 300 до 150.

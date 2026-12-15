--!strict
-- Eight columns, seven rows. S = start, # = roof, * = star, M = observatory.
-- The solver and the game both read these rows. There is no stored input solution.
export type Route = { name: string, par: number, rows: {string} }
local routes: {Route} = {
    {
        name = "Crescent Lane", par = 4,
        rows = {
            ".##.#...",
            "......*.",
            ".#..*...",
            ".#.#..#.",
            "...#..#.",
            "S.*..#..",
            "...#...M",
        },
    },
    {
        name = "Copper Quay", par = 9,
        rows = {
            "..*..#..",
            ".##..#.S",
            "..#.*...",
            "*..#..#.",
            "#..#....",
            "....##..",
            ".#.*...M",
        },
    },
    {
        name = "Night Market", par = 13,
        rows = {
            ".S.....*",
            "##...#..",
            "..#.*..#",
            ".#.....M",
            "..*#..#.",
            "#....#*.",
            "..#....#",
        },
    },
}

return routes

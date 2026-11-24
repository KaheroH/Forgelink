use clap::Parser;
use std::{cell::RefCell, rc::Rc};

pub mod graphics;
pub mod tui;

// Kata: Game of Life
//
// Conway's game of life (see https://en.wikipedia.org/wiki/Conway%27s_Game_of_Life ) starts with a
// two dimensional grid of cells, where each cell is either alive or dead. When calculating the next
// generation of the grid, the following rules should be followed:
//
//   1. Any live cell with fewer than two live neighbours dies, as if caused by underpopulation.
//   2. Any live cell with more than three live neighbours dies, as if by overcrowding.
//   3. Any live cell with two or three live neighbours lives on to the next generation.
//   4. Any dead cell with exactly three live neighbours becomes a live cell.

#[derive(Parser, Debug)]
#[command(version, about, long_about = None)]
pub struct Args {
    // Length of time (in seconds) that the game will last. If not supplied, game will continue
    // indefinitely until user kills the process
    game_time: usize,
}

#[derive(Default, Clone)]
struct Cell {
    alive: bool,
    live_neighbors: usize,
    e_neighbor: Neighbor<Cell>,
    w_neighbor: Neighbor<Cell>,
    n_neigbor: Neighbor<Cell>,
    s_neighbor: Neighbor<Cell>,
    ne_neighbor: Neighbor<Cell>,
    nw_neighbor: Neighbor<Cell>,
    se_neighbor: Neighbor<Cell>,
    sw_neighbor: Neighbor<Cell>,
}
type Neighbor<Cell> = Option<Rc<RefCell<Cell>>>;

impl Cell {
    const ALIVE_SYMBOL: char = '.';
    const DEAD_SYMBOL: char = 'X';

    fn draw(&self) {
        match self.alive {
            true => print!("{}", Cell::ALIVE_SYMBOL),
            false => print!("{}", Cell::DEAD_SYMBOL),
        };
    }

    fn live(&mut self) {
        self.alive = true;
        self.e_neighbor
            .as_ref()
            .inspect(|cell| cell.borrow_mut().live_neighbors += 1);
        self.w_neighbor
            .as_ref()
            .inspect(|cell| cell.borrow_mut().live_neighbors += 1);
        self.n_neigbor
            .as_ref()
            .inspect(|cell| cell.borrow_mut().live_neighbors += 1);
        self.s_neighbor
            .as_ref()
            .inspect(|cell| cell.borrow_mut().live_neighbors += 1);
        self.ne_neighbor
            .as_ref()
            .inspect(|cell| cell.borrow_mut().live_neighbors += 1);
        self.nw_neighbor
            .as_ref()
            .inspect(|cell| cell.borrow_mut().live_neighbors += 1);
        self.se_neighbor
            .as_ref()
            .inspect(|cell| cell.borrow_mut().live_neighbors += 1);
        self.sw_neighbor
            .as_ref()
            .inspect(|cell| cell.borrow_mut().live_neighbors += 1);
    }

    fn die(&mut self) {
        self.alive = false;
    }
}

pub struct Biome {
    grid: Vec<Vec<Rc<RefCell<Cell>>>>,
    cols: usize,
    rows: usize,
}

impl Default for Biome {
    fn default() -> Self {
        let cols = 5;
        let rows = 5;
        let grid: Vec<Vec<Rc<RefCell<Cell>>>> = (0..rows)
            .map(|_| {
                (0..cols)
                    .map(|_| Rc::new(RefCell::new(Cell::default())))
                    .collect()
            })
            .collect();

        for r in 0..rows {
            for c in 0..cols {
                let cell = &grid[r][c];

                cell.borrow_mut().e_neighbor = grid[r].get(c + 1).cloned();
                cell.borrow_mut().w_neighbor = match c {
                    0 => None,
                    _ => grid[r].get(c - 1).cloned(),
                };
                cell.borrow_mut().s_neighbor =
                    grid.get(r + 1).map_or(None, |row| row.get(c).cloned());
                cell.borrow_mut().n_neigbor = match r {
                    0 => None,
                    _ => grid.get(r - 1).map_or(None, |row| row.get(c).cloned()),
                };
                cell.borrow_mut().ne_neighbor =
                    grid.get(r + 1).map_or(None, |row| row.get(c + 1).cloned());
                cell.borrow_mut().nw_neighbor = grid.get(r + 1).map_or(None, |row| match c {
                    0 => None,
                    _ => row.get(c - 1).cloned(),
                });
                cell.borrow_mut().se_neighbor = match r {
                    0 => None,
                    _ => grid.get(r - 1).map_or(None, |row| row.get(c + 1).cloned()),
                };
                cell.borrow_mut().sw_neighbor = match r {
                    0 => None,
                    _ => grid.get(r - 1).map_or(None, |row| match c {
                        0 => None,
                        _ => row.get(c - 1).cloned(),
                    }),
                };
            }
        }

        grid[2][2].borrow_mut().live();
        grid[2][1].borrow_mut().live();
        grid[2][3].borrow_mut().live();

        Biome { cols, rows, grid }
    }
}

impl Biome {
    pub fn draw(&self) {
        self.grid.iter().for_each(|row| {
            row.iter().for_each(|cell| cell.borrow().draw());
            println!();
        });
    }

    // I do not know how to implement updating the grid
    // There is the naive method of iterating through each cell and updating it's neighbors as you go.
    // Then there is the approach of having the cell store a reference to it's neighbors so that they can be directly referenced.
    //
    // This second approach is the one I will implement.
    //
    // For it, I will need:
    //   1. References to adjacent Cell's contained within the definition for the Cell struct
    //   2. A method of creating the initial grid layout by associating cells via the references
    //      created in 1
    //   3. A method of iterating over these related cells by traversing references
    //
    // Does this require a new representation of the grid within the Biome? Something other than a
    // two dimensional array? Nah. Only the method of iteration need change.
    pub fn update(&self) {
        let state_snapshot: Vec<Vec<(bool, usize)>> = self
            .grid
            .iter()
            .map(|row| {
                row.iter()
                    .map(|cell| {
                        let mut cb = cell.borrow_mut();
                        let (alive, ln) = (cb.alive, cb.live_neighbors);
                        cb.live_neighbors = 0;
                        (alive, ln)
                    })
                    .collect()
            })
            .collect();

        for r in 0..self.rows {
            for c in 0..self.cols {
                let mut cell = self.grid[r][c].borrow_mut();
                let (alive, live_neighbors) = state_snapshot[r][c];

                match alive {
                    true => match live_neighbors {
                        ..2 => cell.die(),
                        2 | 3 => cell.live(),
                        3.. => cell.die(),
                    },
                    false => match live_neighbors {
                        3 => cell.live(),
                        _ => (),
                    },
                };
            }
        }
    }
}

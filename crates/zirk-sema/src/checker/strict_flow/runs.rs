//! Which bodies each body may run, for the questions every task asks.

use super::*;

/// A captured value, and the body that declares its variable with its number.
pub(super) type Use = (usize, Option<(Body, Option<u32>)>);

/// Which bodies each body may run. Most roots reach the same large part of the
/// library, so this is asked many times about few bodies: they are numbered
/// once and nothing is looked up by its span after that.
pub(super) struct Runs<'f> {
    flow: &'f Flow,
    numbers: HashMap<Body, u32>,
    pub(super) bodies: Vec<Body>,
    callees: Vec<Vec<u32>>,
    pub(super) uses: Vec<Vec<Use>>,
    /// The last time each body was reached, to know which ones this time.
    reached: Vec<u32>,
    time: u32,
}

impl<'f> Runs<'f> {
    pub(super) fn of(flow: &'f Flow) -> Self {
        let mut numbers: HashMap<Body, u32> = HashMap::new();
        let mut bodies = Vec::new();
        let calls = flow.calls.iter();
        for body in calls
            .flat_map(|(caller, callees)| std::iter::once(caller).chain(callees))
            .copied()
            .chain(flow.roots.iter().map(|root| root.1))
            .chain([None])
        {
            numbers.entry(body).or_insert_with(|| {
                bodies.push(body);
                bodies.len() as u32 - 1
            });
        }
        let callees = bodies
            .iter()
            .map(|body| {
                let callees = flow.calls.get(body).into_iter().flatten();
                callees.map(|callee| numbers[callee]).collect()
            })
            .collect();
        let uses = bodies
            .iter()
            .map(|body| {
                let uses = flow.uses.get(body).into_iter().flatten();
                uses.map(|&(node, _)| {
                    let declared = flow.declared_by.get(&node);
                    (
                        node,
                        declared.map(|body| (*body, numbers.get(body).copied())),
                    )
                })
                .collect()
            })
            .collect();
        Self {
            flow,
            reached: vec![0; bodies.len()],
            time: 0,
            numbers,
            bodies,
            callees,
            uses,
        }
    }

    /// `body` and every body it may run, nearest first. `body` is a root,
    /// or runs or is run by another.
    pub(super) fn from(&mut self, body: Body) -> Vec<u32> {
        self.time += 1;
        let start = self.numbers[&body];
        self.reached[start as usize] = self.time;
        let mut found = vec![start];
        let mut next = 0;
        while let Some(&body) = found.get(next) {
            for &callee in &self.callees[body as usize] {
                if self.reached[callee as usize] != self.time {
                    self.reached[callee as usize] = self.time;
                    found.push(callee);
                }
            }
            next += 1;
        }
        found
    }

    pub(super) fn named(&self, found: &[u32]) -> Vec<Body> {
        found
            .iter()
            .map(|&body| self.bodies[body as usize])
            .collect()
    }

    /// The values that `found` read from outside.
    pub(super) fn captures(&self, found: &[u32]) -> Captured {
        found
            .iter()
            .filter_map(|&body| self.flow.uses.get(&self.bodies[body as usize]))
            .flatten()
            .cloned()
            .collect()
    }

    /// Whether a variable is one that `root` declares itself, or one of a
    /// function that the last call of [`Runs::from`] reached, which each call
    /// makes anew. Code around the root is never such a function, even when
    /// the root runs it again.
    pub(super) fn is_own(&self, declared: Option<(Body, Option<u32>)>, root: Body) -> bool {
        declared.is_some_and(|(declared, number)| {
            self.flow.written_inside(declared, root)
                || (number.is_some_and(|number| self.reached[number as usize] == self.time)
                    && declared.is_some()
                    && !self.flow.written_inside(root, declared))
        })
    }
}

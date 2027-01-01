//! Checks of a whole shader, and which parts of it `main` uses.

use super::{Parsed, Parser, Symbol};
use crate::glsl::builtin::Variable as Known;
use crate::glsl::tree::{ExprKind, FunctionId, Shader, Storage};
use crate::glsl::{Code, Failure, Kept, Stage};
use crate::limits;

/// Calls a function for each expression of some code.
type Visit<'a> = dyn FnMut(&mut dyn FnMut(&crate::glsl::tree::Expr)) + 'a;

impl Parser {
    /// A function that counts in its parameter can get every image of that type.
    fn mark_counted(&mut self) {
        let all = self.variables.iter().filter(|v| v.layout.counted && v.storage != Storage::Uniform);
        let types: Vec<_> = all.map(|v| v.ty.clone()).collect();
        for v in &mut self.variables {
            if v.storage == Storage::Uniform && types.contains(v.ty.innermost().0) {
                v.layout.counted = true;
            }
        }
    }

    pub(super) fn finish(mut self) -> Parsed<Shader> {
        let main = match self.scopes[0].get("main") {
            Some(Symbol::Functions(all)) => {
                all.iter().copied().find(|f| self.functions[*f as usize].body.is_some())
            }
            _ => None,
        };
        let Some(main) = main else { return self.fail("the shader has no function main") };
        let mut open = vec![false; self.functions.len()];
        self.mark(main, &mut open)?;
        let starts: Vec<_> = self.start.iter().map(|(id, e)| (*id, e.clone())).collect();
        for (id, value) in starts {
            // Constants stay, because the shader may read them. The others run in `main`.
            self.variables[id as usize].used = true;
            self.mark_uses(&mut |f| value.visit(f), &mut open)?;
        }
        self.check_colors()?;
        if self.stage == Stage::Geometry {
            let g = &self.geometry;
            if g.input.is_none() || g.output.is_none() || g.max_vertices.is_none() {
                return self
                    .fail("a geometry shader needs layouts for its input, its output and max_vertices");
            }
        }
        if self.stage == Stage::TessControl && self.tessellation.vertices.is_none() {
            return self.fail("a control shader needs a layout with the number of vertices");
        }
        self.mark_counted();
        // Each program keeps them as long as it lives.
        self.variables.shrink_to_fit();
        Ok(Shader {
            stage: self.stage,
            version: self.version,
            variables: self.variables,
            code: Kept::new(Code { functions: self.functions, start: self.start }),
            main,
            // The processor runs the stages before the triangles one by one.
            local_size: self.local_size.unwrap_or([u32::from(self.stage != Stage::Compute); 3]),
            early_tests: self.early_tests,
            geometry: self.geometry,
            tessellation: self.tessellation,
            blends: self.blends,
            warnings: self.warnings,
        })
    }

    /// Marks a function and all that it uses. `open` has the functions on the way here, to find circles.
    fn mark(&mut self, id: FunctionId, open: &mut Vec<bool>) -> Parsed<()> {
        let f = &mut self.functions[id as usize];
        let (name, line) = (f.name.clone(), f.line);
        if std::mem::replace(&mut open[id as usize], true) {
            return Err(Failure::new(line, format!("the function '{name}' calls itself")));
        }
        if !std::mem::replace(&mut f.used, true) {
            let Some(body) = f.body.take() else {
                return Err(Failure::new(line, format!("the function '{name}' has no body")));
            };
            let done = self.mark_uses(&mut |f| body.iter().for_each(|s| s.visit(f)), open);
            self.functions[id as usize].body = Some(body);
            done?;
        }
        open[id as usize] = false;
        Ok(())
    }

    fn mark_uses(&mut self, visit: &mut Visit<'_>, open: &mut Vec<bool>) -> Parsed<()> {
        let mut calls = Vec::new();
        visit(&mut |e| match &e.kind {
            ExprKind::Variable(id) => self.variables[*id as usize].used = true,
            ExprKind::Call(id, _) => calls.push(*id),
            _ => {}
        });
        calls.into_iter().try_for_each(|id| {
            if open[id as usize] || !self.functions[id as usize].used { self.mark(id, open) } else { Ok(()) }
        })
    }

    fn check_colors(&self) -> Parsed<()> {
        if self.stage != Stage::Fragment {
            return Ok(());
        }
        // A function that nobody calls counts too.
        let mut named = [false; 2];
        let mut look = |e: &crate::glsl::tree::Expr| {
            if let ExprKind::Variable(id) = &e.kind {
                let known = self.variables[*id as usize].known;
                named[0] |= known == Some(Known::FragColor);
                named[1] |= known == Some(Known::FragData);
            }
        };
        self.functions.iter().flat_map(|f| f.body.iter().flatten()).for_each(|s| s.visit(&mut look));
        if named == [true; 2] {
            return self.fail("the shader writes gl_FragColor and gl_FragData");
        }
        let own: Vec<_> =
            self.variables.iter().filter(|v| v.storage == Storage::Out && v.known.is_none()).collect();
        if own.len() > 1 && own.iter().any(|v| v.layout.location.is_none()) {
            return self.fail("each of several colors needs a location");
        }
        let mut taken = [0u32; 2];
        for v in own {
            let (_, count) = v.ty.innermost();
            let first = v.layout.location.unwrap_or(0);
            if first as usize + count as usize > limits::DRAW_BUFFERS {
                return Err(Failure::new(v.line, format!("the location of '{}' is too large", v.name)));
            }
            let bits = ((1u32 << count) - 1) << first;
            let index = v.layout.index.unwrap_or(0).min(1) as usize;
            if taken[index] & bits != 0 {
                return Err(Failure::new(v.line, "two colors have the same location"));
            }
            taken[index] |= bits;
        }
        Ok(())
    }
}

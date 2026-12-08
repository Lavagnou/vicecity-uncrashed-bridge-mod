// SPDX-License-Identifier: GPL-3.0-or-later
// For each target VA (args[0], one hex per line): references to [va-before, va+after),
// grouped by function, with the referenced offset; then decompiles the small functions.
// args: targets out before after maxDecompSize
import ghidra.app.script.GhidraScript;
import ghidra.app.decompiler.*;
import ghidra.program.model.address.*;
import ghidra.program.model.listing.*;
import ghidra.program.model.symbol.*;
import java.nio.file.*;
import java.util.*;

public class RefsNear extends GhidraScript {
    @Override
    protected void run() throws Exception {
        String[] a = getScriptArgs();
        List<String> lines = Files.readAllLines(Paths.get(a[0]));
        int before = Integer.parseInt(a[2]), after = Integer.parseInt(a[3]);
        long maxSize = Long.parseLong(a[4]);
        ReferenceManager rm = currentProgram.getReferenceManager();
        StringBuilder out = new StringBuilder();
        Set<Function> toDecomp = new LinkedHashSet<>();
        for (String l : lines) {
            l = l.trim(); if (l.isEmpty()) continue;
            long va = Long.parseUnsignedLong(l.replace("0x", ""), 16);
            out.append("\n##### TARGET ").append(l).append("\n");
            Map<Function, TreeSet<String>> byF = new LinkedHashMap<>();
            for (long x = va - before; x < va + after; x++) {
                Address ad = toAddr(x);
                for (Reference r : rm.getReferencesTo(ad)) {
                    Function f = getFunctionContaining(r.getFromAddress());
                    String k = String.format("%+d%s", x - va, r.getReferenceType().isWrite() ? "W" : "");
                    byF.computeIfAbsent(f, z -> new TreeSet<>()).add(k);
                }
            }
            for (Map.Entry<Function, TreeSet<String>> e : byF.entrySet()) {
                Function f = e.getKey();
                if (f == null) { out.append("  (no function) ").append(e.getValue()).append("\n"); continue; }
                long sz = f.getBody().getNumAddresses();
                out.append("  ").append(f.getEntryPoint()).append(" size ").append(sz)
                   .append(" offs ").append(e.getValue()).append("\n");
                if (sz <= maxSize) toDecomp.add(f);
            }
        }
        DecompInterface d = new DecompInterface();
        d.openProgram(currentProgram);
        for (Function f : toDecomp) {
            out.append("\n=== ").append(f.getEntryPoint()).append(" size ").append(f.getBody().getNumAddresses()).append("\n");
            DecompileResults r = d.decompileFunction(f, 60, monitor);
            if (r != null && r.decompileCompleted()) out.append(r.getDecompiledFunction().getC());
            else out.append("decompile failed\n");
        }
        Files.writeString(Paths.get(a[1]), out.toString());
        println("refsnear done: " + toDecomp.size() + " decompiled");
    }
}

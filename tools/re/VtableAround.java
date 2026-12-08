// SPDX-License-Identifier: GPL-3.0-or-later
// args: entries-file (hex addresses of vtable slots), out, radius, maxDecomp
// For each slot address: finds the vtable start (walks back over pointers into .text), prints
// every entry (index, target, size), and decompiles targets within +-radius of the slot (first table only).
import ghidra.app.script.GhidraScript;
import ghidra.app.decompiler.*;
import ghidra.program.model.address.*;
import ghidra.program.model.listing.*;
import ghidra.program.model.mem.*;
import java.nio.file.*;
import java.util.*;

public class VtableAround extends GhidraScript {
    boolean isCode(long v) { return v >= 0x140001000L && v < 0x1467e2000L && getFunctionAt(toAddr(v)) != null; }
    long q(long a) throws Exception { return currentProgram.getMemory().getLong(toAddr(a)); }
    @Override
    protected void run() throws Exception {
        String[] a = getScriptArgs();
        int radius = Integer.parseInt(a[2]); long maxD = Long.parseLong(a[3]);
        StringBuilder out = new StringBuilder();
        Set<Function> dec = new LinkedHashSet<>();
        boolean first = true;
        for (String l : Files.readAllLines(Paths.get(a[0]))) {
            l = l.trim(); if (l.isEmpty()) continue;
            long slot = Long.parseUnsignedLong(l.replace("0x", ""), 16);
            long start = slot;
            while (isCode(q(start - 8))) start -= 8;
            long end = slot;
            while (isCode(q(end + 8))) end += 8;
            int idx = (int) ((slot - start) / 8);
            out.append("\n##### VTABLE ").append(Long.toHexString(start)).append(" entries ").append((end - start) / 8 + 1)
               .append(" slot ").append(idx).append("\n");
            for (long e = start; e <= end; e += 8) {
                int i = (int) ((e - start) / 8);
                if (Math.abs(i - idx) > radius) continue;
                Function f = getFunctionAt(toAddr(q(e)));
                if (f == null) { out.append("  [" + i + "] ?" + System.lineSeparator()); continue; }
                out.append(String.format("  [%3d] %s size %d%s%n", i, f.getEntryPoint(), f.getBody().getNumAddresses(), i == idx ? "  <== slot" : ""));
                if (first && f.getBody().getNumAddresses() <= maxD) dec.add(f);
            }
            first = false;
        }
        DecompInterface d = new DecompInterface();
        d.openProgram(currentProgram);
        for (Function f : dec) {
            out.append("\n=== ").append(f.getEntryPoint()).append(" size ").append(f.getBody().getNumAddresses()).append("\n");
            DecompileResults r = d.decompileFunction(f, 60, monitor);
            out.append(r != null && r.decompileCompleted() ? r.getDecompiledFunction().getC() : "decompile failed\n");
        }
        Files.writeString(Paths.get(a[1]), out.toString());
        println("vtables done: " + dec.size());
    }
}

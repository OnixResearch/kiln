pub(super) fn render_mention_svg(doc: &mut super::HtmlDoc, graph: &kiln_core::fleet::MentionGraph) {
    let count = graph.nodes.len();
    doc.push_fmt(format_args!(
        "<svg class=\"mention-svg\" viewBox=\"0 0 360 260\" role=\"img\" aria-label=\"Replayable mention graph\">\
         <defs><marker id=\"arrow\" viewBox=\"0 0 10 10\" refX=\"9\" refY=\"5\" markerWidth=\"6\" markerHeight=\"6\" orient=\"auto-start-reverse\">\
         <path d=\"M 0 1 L 10 5 L 0 9 z\" fill=\"currentColor\"/></marker></defs>"
    ));
    if count == 0 {
        doc.push_str("<text x=\"180\" y=\"130\" text-anchor=\"middle\" fill=\"currentColor\" font-size=\"12\">No roster nodes</text></svg>");
        return;
    }
    let positions = compute_node_positions(graph);
    render_svg_edges(doc, graph, &positions);
    render_svg_nodes(doc, graph, &positions);
    doc.push_str("</svg>");
}

fn compute_node_positions(graph: &kiln_core::fleet::MentionGraph) -> Vec<(&str, f64, f64)> {
    let Ok(count_u32) = u32::try_from(graph.nodes.len()) else {
        return Vec::new();
    };
    let count_f = f64::from(count_u32).max(1.0);
    let mut positions = Vec::with_capacity(graph.nodes.len());
    let cx = 180.0_f64;
    let cy = 130.0_f64;
    let radius = if count_u32 == 1 { 0.0_f64 } else { 88.0_f64 };
    for (index, node) in graph.nodes.iter().enumerate() {
        let Ok(index_u32) = u32::try_from(index) else {
            break;
        };
        let angle = (2.0 * std::f64::consts::PI * f64::from(index_u32) / count_f)
            - std::f64::consts::FRAC_PI_2;
        positions.push((
            node.member.as_str(),
            cx + radius * angle.cos(),
            cy + radius * angle.sin(),
        ));
    }
    positions
}

fn render_svg_edges(
    doc: &mut super::HtmlDoc,
    graph: &kiln_core::fleet::MentionGraph,
    positions: &[(&str, f64, f64)],
) {
    for edge in &graph.edges {
        let from_pos = positions.iter().find(|(n, _, _)| *n == edge.from.as_str());
        let to_pos = positions.iter().find(|(n, _, _)| *n == edge.to.as_str());
        if let (Some((_, x1, y1)), Some((_, x2, y2))) = (from_pos, to_pos) {
            let dx = x2 - x1;
            let dy = y2 - y1;
            let dist = dx.hypot(dy).max(1.0);
            let pad = 22.0;
            let sx = x1 + dx * (pad / dist);
            let sy = y1 + dy * (pad / dist);
            let ex = x2 - dx * (pad / dist);
            let ey = y2 - dy * (pad / dist);
            let mx = (sx + ex) / 2.0;
            let my = (sy + ey) / 2.0 - 5.0;
            let weight_f: f64 = match edge.weight {
                0 => 0.0,
                1 => 1.0,
                2 => 2.0,
                3 => 3.0,
                4 => 4.0,
                5 => 5.0,
                _ => 6.0,
            };
            let stroke = (1.2 + weight_f * 0.5).min(4.2);
            doc.push_fmt(format_args!(
                "<line x1=\"{sx:.1}\" y1=\"{sy:.1}\" x2=\"{ex:.1}\" y2=\"{ey:.1}\" \
                 stroke=\"currentColor\" stroke-opacity=\"0.65\" stroke-width=\"{stroke:.1}\" marker-end=\"url(#arrow)\">\
                 <title>{} -&gt; {} (weight {})</title></line>\
                 <text x=\"{mx:.1}\" y=\"{my:.1}\" text-anchor=\"middle\" fill=\"currentColor\" font-size=\"10\">{}</text>",
                super::escape_html(&edge.from),
                super::escape_html(&edge.to),
                edge.weight,
                edge.weight,
            ));
        }
    }
}

fn render_svg_nodes(
    doc: &mut super::HtmlDoc,
    graph: &kiln_core::fleet::MentionGraph,
    positions: &[(&str, f64, f64)],
) {
    for ((name, x, y), node) in positions.iter().zip(graph.nodes.iter()) {
        let label = super::escape_html(name);
        let role = node.role.as_str();
        let text_y = y + 3.0;
        doc.push_fmt(format_args!(
            "<g><circle cx=\"{x:.1}\" cy=\"{y:.1}\" r=\"18\" fill=\"var(--secondary)\" stroke=\"currentColor\" stroke-width=\"1.5\"/>\
             <title>{label} ({role}, posts={}, in={}, out={})</title>\
             <text x=\"{x:.1}\" y=\"{text_y:.1}\" text-anchor=\"middle\" fill=\"currentColor\" font-size=\"10\">{label}</text></g>",
            node.post_count, node.mentions_in, node.mentions_out,
        ));
    }
}

pub(super) fn render_edge_table(doc: &mut super::HtmlDoc, graph: &kiln_core::fleet::MentionGraph) {
    if graph.edges.is_empty() {
        doc.push_str("<p class=\"empty\">No mention edges at or before this cursor.</p>");
        return;
    }
    doc.push_str(
        "<div class=\"tbl-wrap\"><table><thead><tr><th>From</th><th>To</th><th>Weight</th><th>Last Seq</th><th>Kinds</th></tr></thead><tbody>",
    );
    for edge in &graph.edges {
        let kinds = edge
            .kinds
            .iter()
            .map(|kind| kind.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        doc.push_fmt(format_args!(
            "<tr><td><code>{}</code></td><td><code>{}</code></td>\
             <td class=\"mono\">{}</td><td class=\"mono\">#{}</td>\
             <td class=\"mono\">{}</td></tr>",
            super::escape_html(&edge.from),
            super::escape_html(&edge.to),
            edge.weight,
            edge.last_seq,
            super::escape_html(&kinds),
        ));
    }
    doc.push_str("</tbody></table></div>");
}

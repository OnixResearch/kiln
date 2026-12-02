pub(super) fn render_member_row(doc: &mut super::HtmlDoc, member: &kiln_core::fleet::SwarmMember) {
    let name = super::escape_html(&member.name);
    let role_str = member.role.as_str();
    let state_desc = match &member.state {
        kiln_core::fleet::SwarmMemberState::Working => "working".to_owned(),
        kiln_core::fleet::SwarmMemberState::Waiting { since_seq } => {
            format!("waiting (since #{since_seq})")
        }
        kiln_core::fleet::SwarmMemberState::PausedQuota {
            checkpoint_commit,
            board_cursor,
            reason,
            ..
        } => {
            let ckpt = checkpoint_commit
                .as_deref()
                .and_then(|c| c.get(..8))
                .unwrap_or("none");
            format!("paused_quota (cursor #{board_cursor}, ckpt {ckpt}: {reason})")
        }
        kiln_core::fleet::SwarmMemberState::Retired => "retired".to_owned(),
        kiln_core::fleet::SwarmMemberState::Terminal => "terminal".to_owned(),
    };
    let scope_text = member
        .scope
        .as_ref()
        .map_or_else(|| "read-only".to_owned(), |s| s.text());
    let fence_text = member
        .claim_fence
        .map_or_else(|| "–".to_owned(), |f| f.to_string());
    let last_post = member
        .last_post_seq
        .map_or_else(|| "–".to_owned(), |s| format!("#{s}"));
    doc.push_fmt(format_args!(
        "<tr><td><code>{name}</code></td>\
         <td><span class=\"badge badge-{role_str}\">{role_str}</span></td>\
         <td>{}</td><td><code>{}</code></td><td><code>{}</code></td><td><code>{}</code></td>\
         <td><code>{}</code></td><td class=\"mono\">{}</td><td class=\"mono\">{}</td>\
         <td class=\"mono\">{}</td></tr>",
        super::escape_html(&state_desc),
        super::escape_html(&member.host),
        super::escape_html(&member.harness),
        super::escape_html(&member.model),
        super::escape_html(&scope_text),
        super::escape_html(&fence_text),
        member.budget_draw,
        super::escape_html(&last_post),
    ));
}

pub(super) fn render_post_row(doc: &mut super::HtmlDoc, post: &kiln_core::fleet::BoardPost) {
    let mentions = if post.mentions.is_empty() {
        "–".to_owned()
    } else {
        post.mentions
            .iter()
            .map(format_mention)
            .collect::<Vec<_>>()
            .join(", ")
    };
    let role_str = post.sender_role.as_str();
    let kind_str = post.kind.as_str();
    let mut extra = super::HtmlDoc::with_capacity(64);
    if let Some(reply) = post.in_reply_to {
        extra.push_fmt(format_args!("\n[reply to #{reply}]"));
    }
    if let Some(commit) = &post.candidate_commit {
        extra.push_fmt(format_args!("\n[commit {commit}]"));
    }
    let extra_text = extra.into_string();
    doc.push_fmt(format_args!(
        "<tr><td class=\"mono\">#{}</td><td><code>{}</code></td>\
         <td><span class=\"badge badge-{role_str}\">{role_str}</span></td>\
         <td><span class=\"badge\">{kind_str}</span></td>\
         <td class=\"mono\">{}</td>\
         <td><pre class=\"post-body\">{}{}</pre></td></tr>",
        post.seq,
        super::escape_html(&post.sender),
        super::escape_html(&mentions),
        super::escape_html(&post.body),
        super::escape_html(&extra_text),
    ));
}

fn format_mention(target: &kiln_core::fleet::MentionTarget) -> String {
    match target {
        kiln_core::fleet::MentionTarget::Member(name) => format!("@{name}"),
        kiln_core::fleet::MentionTarget::Role(role) => format!("@role:{}", role.as_str()),
        kiln_core::fleet::MentionTarget::All => "@all".to_owned(),
    }
}

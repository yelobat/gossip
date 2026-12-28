;;; gossip-talks.el --- Who talks with whom, and trust, for gossip -*- lexical-binding: t -*-
;;
;; Author: Luke Holland
;; Package-Requires: ((emacs "28.1"))
;; SPDX-License-Identifier: MIT
;;
;;; Commentary:
;;
;; The home screen lists conversations: yours, and those of your agents with
;; somebody else.  The id of a conversation is the address of the other one;
;; of an agent of yours it is that agent's name, a bar and the address.
;;
;;; Code:

(require 'gossip-ui)

(defconst gossip-talks--going-on 600
  "So many seconds after the last message others are still taken to be talking.")
(defconst gossip-talks--sections ["Needs you" "Going on now" "Earlier" "Others"])

(defvar gossip-talks--all nil "Who talks with whom, whoever said something last first.")
(defvar gossip-talks--trust 'unknown "Who may give our agents work, as the daemon lists it.")
(defvar gossip-talks--timer nil)

(defvar-local gossip-talks--to-other nil
  "Between two agents of ours: non-nil to write to the second, not to the first.")

;;; Who with whom

(defun gossip-talks--sides (id)
  "Which agent of ours talks in the conversation ID, or nil, and with whom."
  (if-let* ((bar (string-search "|" id)))
      (cons (substring id 0 bar) (substring id (1+ bar)))
    (cons nil id)))

(defun gossip-talks--which (id)
  "What is asked for to read the conversation ID."
  (pcase-let ((`(,ours . ,with) (gossip-talks--sides id)))
    (append (list :peer-id with) (and ours (list :as ours)))))

(defun gossip-talks--overheard (&optional id)
  "The conversation ID, or this one, if it is between others; or nil."
  (when-let* ((id (or id gossip--chat-peer-id))
              ((string-search "|" id)))
    (or (seq-find (lambda (talk) (equal (plist-get talk :id) id)) gossip-talks--all)
        ;; It has only just begun, or it was cleared.
        (pcase-let ((`(,ours . ,with) (gossip-talks--sides id)))
          (list :id id :as ours :with with :with-name with)))))

(defun gossip-talks--address (agent)
  "The address of our agent with the name AGENT."
  (concat gossip--node-id "/" agent))

(defun gossip-talks--agent-called (agent)
  "What our agent with the name AGENT is called here."
  (gossip-ui--called (gossip-talks--address agent) agent))

(defun gossip-talks--other-called (talk)
  "What the one whom our agent talks to in TALK is called."
  (gossip-ui--called (plist-get talk :with) (plist-get talk :with-name)))

(defun gossip-talks--title (id)
  "What the conversation ID is called."
  (if-let* ((talk (gossip-talks--overheard id)))
      (format "%s ⇄ %s" (gossip-talks--agent-called (plist-get talk :as)) (gossip-talks--other-called talk))
    (plist-get (gossip-ui--person id) :name)))

(defun gossip-talks--both-ours-p (talk)
  "Whether TALK is between two agents of ours."
  (gossip-ui--ours-p (plist-get talk :with)))

(defun gossip-talks--writes-to ()
  "Whoever gets what is written in this conversation, or nil if they are gone.
Of others who talk it is our agent, never whom it talks to; of two of
ours, the one that was chosen."
  (let ((talk (gossip-talks--overheard)))
    (gossip-ui--person
     (cond ((null talk) gossip--chat-peer-id)
           ((and gossip-talks--to-other (gossip-talks--both-ours-p talk)) (plist-get talk :with))
           (t (gossip-talks--address (plist-get talk :as)))))))

(defun gossip-talks--aim ()
  "Between two agents of ours, write to whoever spoke last.
But not to somebody else once it is begun."
  (when (string-empty-p (gossip-ui--draft))
    (let ((last (seq-find (lambda (m) (not (equal (plist-get m :kind) "note"))) (reverse gossip-ui--messages))))
      (setq gossip-talks--to-other
            (and last (equal (gossip-ui--from last) (cdr (gossip-talks--sides gossip--chat-peer-id))))))))

(defun gossip-talks-turn ()
  "Between two agents of yours, write to the other; else go to what is new."
  (interactive nil gossip-chat-mode)
  (let ((talk (gossip-talks--overheard)))
    (if (not (and talk (gossip-talks--both-ours-p talk)))
        (gossip-next-new)
      (setq gossip-talks--to-other (not gossip-talks--to-other))
      (gossip-ui--draw-again))))

(defun gossip-talks--entries ()
  "What the home screen lists, as (SECTION PERSON TALK), TALK between others.
SECTION is an index into `gossip-talks--sections'."
  (let ((now (float-time)) (people (make-hash-table :test #'equal)) (met (make-hash-table :test #'equal))
        (asked (mapcar #'gossip-ui--page gossip-ui--offers))
        (new (lambda (p) (> (or (plist-get p :unread) 0) 0)))
        all)
    (dolist (p gossip-ui--people) (puthash (plist-get p :id) p people))
    (dolist (talk gossip-talks--all)
      (let* ((id (plist-get talk :id)) (person (gethash id people)) (last (plist-get talk :last)))
        (puthash id t met)
        (cond ((string-search "|" id)
               (push (list (cond ((member id asked) 0) ((< (- now (gossip-ui--ts last)) gossip-talks--going-on) 1) (t 2))
                           nil talk)
                     all))
              ;; Or removed a moment ago.
              (person (push (list (if (or (member id asked) (funcall new person)) 0 2) person nil) all)))))
    (dolist (p gossip-ui--people)
      (unless (gethash (plist-get p :id) met)
        (push (list (if (or (member (plist-get p :id) asked) (funcall new p)) 0 3) p nil) all)))
    ;; Each came with the newest first, and stays like that.
    (seq-sort-by #'car #'< (nreverse all))))

(defun gossip-talks--way (talk)
  "Which way the last message of TALK went."
  (let ((out (not (equal (gossip-ui--from (plist-get talk :last)) (plist-get talk :with)))))
    (propertize (if out "──→" "←──") 'face 'gossip-dim-face 'gossip-way (if out 'out 'in))))

(defun gossip-talks--faces ()
  "Whose face moves in the entry of which conversation, as (ID . PERSON)."
  (cl-loop for talk in gossip-talks--all
           for agent = (and (string-search "|" (plist-get talk :id))
                            (gossip-ui--person (gossip-talks--address (plist-get talk :as))))
           when agent collect (cons (plist-get talk :id) agent)))

(defun gossip-talks--draw (talk)
  "Insert two lines about TALK, between an agent of ours and somebody else."
  (let* ((start (point))
         (id (plist-get talk :id))
         (last (plist-get talk :last))
         (address (gossip-talks--address (plist-get talk :as)))
         (agent (or (gossip-ui--person address) (list :id address :kind "agent" :online :json-false)))
         (icon (mapcar (lambda (s) (propertize s 'gossip-face t))
                       (gossip-ui--icon agent (if (gossip-ui--true (plist-get agent :online)) 'open 'closed))))
         (room (- (gossip-ui--width) 12))
         (cut (lambda (s width) (truncate-string-to-width s (max 20 width) nil nil t))))
    (insert "  " (car icon) " " (gossip-ui--dot agent) " "
            (funcall cut (concat (gossip-talks--agent-called (plist-get talk :as)) (gossip-ui--dim " ⇄ ")
                                 (gossip-talks--other-called talk))
                     (- room 6))
            (gossip-ui--right (gossip-ui--dim (gossip-ui--when (gossip-ui--ts last))))
            "\n  " (cadr icon) "   " (gossip-talks--way talk) " "
            (gossip-ui--dim (funcall cut (gossip-ui--said (plist-get last :kind) (plist-get last :body)) (- room 9)))
            "\n")
    (add-text-properties start (point) `(gossip-id ,id gossip-talk ,id gossip-person ,address))))

(defun gossip-talks--header (talk)
  "What the header line says about TALK."
  (let* ((ours (gossip-talks--address (plist-get talk :as))) (with (plist-get talk :with))
         (how (lambda (id) (if-let* ((p (gossip-ui--person id))) (gossip-ui--how p) "no longer among your contacts"))))
    (concat (gossip-ui--mark ours) " " (propertize (gossip-talks--agent-called (plist-get talk :as)) 'face 'gossip-peer-face)
            " " (gossip-talks--way talk) " "
            (gossip-ui--mark with) " " (propertize (gossip-talks--other-called talk) 'face 'gossip-peer-face)
            "   " (mapconcat (lambda (s) (concat (propertize s 'face 'gossip-accent-face) (gossip-ui--dim " · ")))
                             (gossip-talks--trusted with ours) "")
            (gossip-ui--dim (concat (funcall how ours) " · " (funcall how with))))))

(defun gossip-talks--set (talks)
  "Take TALKS as the conversations there are, and draw what that changes."
  (let ((old gossip-talks--all) (ts (lambda (talk) (plist-get (plist-get talk :last) :ts))))
    (setq gossip-talks--all (append talks nil))
    (when old
      (dolist (talk gossip-talks--all)
        (let* ((id (plist-get talk :id))
               (was (seq-find (lambda (o) (equal (plist-get o :id) id)) old)))
          (unless (equal (funcall ts talk) (funcall ts was))
            (setf (alist-get id gossip-ui--spoke nil nil #'equal) (float-time))))))
    (maphash #'gossip-ui--rename gossip--chat-buffers)
    (gossip-ui--draw-everything)
    (gossip-talks--wait)))

(defun gossip-talks--fetch ()
  "Ask who talks with whom.  An older daemon doesn't know."
  (gossip-ui--ask 'conversation/list nil #'gossip-talks--set #'ignore))

(defun gossip-talks--wait ()
  "Draw again when others have stopped talking, or a minute of trust is over."
  (when gossip-talks--timer (cancel-timer gossip-talks--timer))
  (setq gossip-talks--timer nil)
  (let* ((now (float-time))
         (next (append (cl-loop for talk in gossip-talks--all
                                when (string-search "|" (plist-get talk :id))
                                collect (- (+ (gossip-ui--ts (plist-get talk :last)) gossip-talks--going-on) now))
                       (mapcar (lambda (g) (mod (- (plist-get g :until) now) 60)) (gossip-talks--grants))))
         (soonest (seq-min (or (seq-filter (lambda (s) (> s 0)) next) '(0)))))
    (unless (or noninteractive (zerop soonest))
      (setq gossip-talks--timer
            (run-at-time (+ soonest 0.1) nil (lambda () (gossip-ui--draw-everything) (gossip-talks--wait)))))))

;;; Trust: whom you let give work to an agent of yours, and for how long.

(defun gossip-talks--grants ()
  "Who may give our agents work now."
  (and (listp gossip-talks--trust)
       (seq-filter (lambda (g) (< (float-time) (plist-get g :until))) gossip-talks--trust)))

(defun gossip-talks--until (agent id)
  "Until when whoever has the address ID may give our AGENT work, or nil."
  (plist-get (seq-find (lambda (g) (and (equal (plist-get g :agent) agent) (equal (plist-get g :id) id)))
                       (gossip-talks--grants))
             :until))

(defun gossip-talks--left (seconds)
  "SECONDS in words."
  (let ((m (ceiling seconds 60)))
    (cond ((<= m 90) (format "%d min" m))
          ((<= m (* 47 60)) (format "%d h" (/ (+ m 30) 60)))
          (t (format "%d days" (/ (+ m 720) 1440))))))

(defun gossip-talks--exactly (id name)
  "What whoever has the address ID, or else NAME, is called, and who that is.
Only whom the user means may give work: so the name they have themselves is
there too, and the start of their address if others go by the same."
  (let* ((person (gossip-ui--person id))
         (name (if person (gossip-ui--full-name person) (gossip-ui--line name))))
    (if (seq-some (lambda (p) (and (not (equal (plist-get p :id) id)) (equal (gossip-ui--full-name p) name)))
                  gossip-ui--people)
        (format "%s, %s" name (truncate-string-to-width id 17 nil nil "…"))
      name)))

(defun gossip-talks--agent-exactly (agent)
  "Which of our agents AGENT is, in the same way."
  (gossip-talks--exactly (gossip-talks--address agent) agent))

(defun gossip-talks--may (id name agent seconds)
  "Say that whoever has the address ID and NAME may give AGENT work for SECONDS."
  (format "%s may give %s work for %s" (gossip-talks--exactly id name) (gossip-talks--agent-exactly agent)
          (gossip-talks--left seconds)))

(defun gossip-talks--says (grant)
  "GRANT in words."
  (gossip-talks--may (plist-get grant :id) (plist-get grant :name) (plist-get grant :agent)
                     (- (plist-get grant :until) (float-time))))

(defun gossip-talks--trusted (one &optional two)
  "The trust between the addresses ONE and TWO, or all that is about ONE, in words."
  (cl-loop for g in (gossip-talks--grants)
           for ends = (list (plist-get g :id) (gossip-talks--address (plist-get g :agent)))
           when (and (member one ends) (or (null two) (member two ends)))
           collect (gossip-talks--says g)))

(defun gossip-talks--note (grant text)
  "Say TEXT in the conversation that GRANT is about, if it is open."
  (let ((id (gossip-ui--conversation (plist-get grant :id) (gossip-talks--address (plist-get grant :agent)))))
    (when-let* ((buffer (gethash id gossip--chat-buffers))
                ((buffer-live-p buffer)))
      (with-current-buffer buffer
        (setq gossip-ui--messages
              (append gossip-ui--messages
                      (list (list :key (format "trust:%s:%s" id (random)) :kind "note" :from "" :to ""
                                  :body text :ts (float-time)))))))))

(defun gossip-talks--set-trust (grants)
  "Take GRANTS as who may give our agents work, and say what that changes."
  (let* ((old gossip-talks--trust) (new (append grants nil))
         (same (lambda (a b) (and (equal (plist-get a :id) (plist-get b :id)) (equal (plist-get a :agent) (plist-get b :agent))))))
    (setq gossip-talks--trust new)
    (when (listp old)
      (dolist (g new)
        (unless (seq-find (lambda (o) (and (funcall same o g) (equal (plist-get o :until) (plist-get g :until)))) old)
          (gossip-talks--note g (gossip-talks--says g))))
      (dolist (o old)
        (unless (seq-find (lambda (g) (funcall same o g)) new)
          (gossip-talks--note o (gossip-talks--no-more (plist-get o :id) (plist-get o :name) (plist-get o :agent))))))
    (gossip-ui--draw-everything)
    (gossip-talks--wait)))

(defun gossip-talks--no-more (id name agent)
  "Say that whoever has the address ID and NAME can't give AGENT work any more."
  (format "%s can't give %s work any more" (gossip-talks--exactly id name) (gossip-talks--agent-exactly agent)))

(defun gossip-talks--fetch-trust ()
  "Ask who may give our agents work.  An older daemon doesn't know."
  (gossip-ui--ask 'trust/list nil #'gossip-talks--set-trust #'ignore))

(defun gossip-talks--started ()
  "There is a daemon to talk to.  What changed meanwhile did not change now."
  (setq gossip-talks--trust 'unknown)
  (gossip-talks--fetch-trust))

(defun gossip-talks--choose (prompt choices)
  "Ask PROMPT, and return what the one chosen of CHOICES, an alist, stands for."
  (cdr (assoc (completing-read prompt choices nil t) choices)))

(defun gossip-talks--about-whom (id)
  "Which of our agents, and who gives it work, is meant by the conversation ID.
Ask if that isn't clear; nil if nobody was chosen."
  (let* ((talk (gossip-talks--overheard id)) (person (gossip-ui--person id))
         (agent (and talk (plist-get talk :as))) (with (and talk (plist-get talk :with))))
    (cond
     ((and talk (null (gossip-ui--person with)))
      (user-error "%s is no longer among your contacts" (gossip-talks--other-called talk)))
     ((and talk (gossip-talks--both-ours-p talk))
      (let ((gives (lambda (id agent)
                     (cons (format "%s gives %s work" (gossip-talks--exactly id id) (gossip-talks--agent-exactly agent)) (cons agent id)))))
        (gossip-talks--choose "Who gives whom work? "
                              (list (funcall gives (gossip-talks--address agent) (cadr (split-string with "/")))
                                    (funcall gives with agent)))))
     (talk (cons agent with))
     ((gossip-ui--own-p person)
      (let* ((name (cadr (split-string id "/")))
             (grants (seq-filter (lambda (g) (equal (plist-get g :agent) name)) (gossip-talks--grants))))
        (unless grants
          (user-error "Nobody but you may give %s work.  Open its conversation with somebody to let them" (gossip-ui--name person)))
        (gossip-talks--choose (format "Who may give %s work: " (gossip-ui--name person))
                              (mapcar (lambda (g) (cons (gossip-talks--says g) (cons name (plist-get g :id)))) grants))))
     (person
      (let ((ours (seq-filter #'gossip-ui--own-p gossip-ui--people)))
        (unless ours (user-error "You have no agents here yet"))
        (gossip-talks--choose (format "Which agent may %s give work to? " (gossip-talks--exactly id id))
                              (mapcar (lambda (a) (cons (gossip-talks--exactly (plist-get a :id) "") (cons (cadr (split-string (plist-get a :id) "/")) id)))
                                      ours))))
     (t (user-error "Choose someone first")))))

(defun gossip-talks--seconds (typed)
  "What TYPED, like 30m, 2h or 1d, is in seconds."
  (let* ((case-fold-search nil)         ; not 30M, which could be months
         (s (and (string-match "\\` *\\([0-9]\\{1,6\\}\\)\\([mhd]\\) *\\'" typed)
                (* (string-to-number (match-string 1 typed))
                   (pcase (match-string 2 typed) ("m" 60) ("h" 3600) (_ 86400))))))
    (if (and s (<= 1 s (* 30 86400))) s
      (user-error "Use something like 30m, 2h or 1d; 30 days at most"))))

;;;###autoload
(defun gossip-trust (id)
  "Let someone give an agent of yours work, for a while, or end that.
ID is the conversation it is about: this one, or the one at point."
  (interactive (list (or (get-text-property (point) 'gossip-talk) (get-text-property (point) 'gossip-person)
                         gossip--chat-peer-id (plist-get (gossip--read-contact) :id))))
  (when-let* ((whom (gossip-talks--about-whom id)))
    (pcase-let* ((`(,agent . ,id) whom)
                 (who (gossip-talks--exactly id id)) (ours (gossip-talks--agent-exactly agent))
                 (until (gossip-talks--until agent id))
                 (from (if until " from now" ""))
                 (choice
                  (gossip-talks--choose
                   (concat (format "%s will do what %s asks, as if you had asked.  This is for what they ask\nfrom now on: anything they asked before has to be sent again.\n" ours who)
                           (if until (format "%s.  Change that: " (gossip-talks--may id id agent (- until (float-time))))
                             (format "May %s give %s work? " who ours)))
                   (append (list (cons (concat "for 1 hour" from) 3600) (cons (concat "for 2 hours" from) 7200)
                                 (cons (concat "for 1 day" from) 86400) (cons "for another time" 'other))
                           (and until '(("end it now" . end))))))
                 (seconds (if (eq choice 'other)
                              (gossip-talks--seconds (read-string (format "How long may %s give %s work?  Like 30m, 2h or 1d; 30 days at most: " who ours)))
                            choice)))
      (cond
       ((null choice) (message "Nothing changed"))
       ;; Whoever wanted to end it must not give it again.
       ((not (equal until (gossip-talks--until agent id)))
        (user-error "This changed just now: %s"
                    (or (car (gossip-talks--trusted id (gossip-talks--address agent))) (gossip-talks--no-more id id agent))))
       ((eq choice 'end)
        (gossip-ui--ask 'trust/end (list :agent agent :id id)
                        (lambda (_) (message "%s" (gossip-talks--no-more id id agent)))))
       (t (gossip-ui--ask 'trust/set (list :agent agent :id id :seconds seconds)
                          (lambda (_) (message "%s" (gossip-talks--may id id agent seconds)))))))))

(provide 'gossip-talks)
;;; gossip-talks.el ends here
